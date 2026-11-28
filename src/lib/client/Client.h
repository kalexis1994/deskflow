/*
 * Deskflow -- mouse and keyboard sharing utility
 * SPDX-FileCopyrightText: (C) 2025 - 2026 Deskflow Developers
 * SPDX-FileCopyrightText: (C) 2012 - 2016, 2026 Synergy App Ltd
 * SPDX-FileCopyrightText: (C) 2002 Chris Schoeneman
 * SPDX-License-Identifier: GPL-2.0-only WITH LicenseRef-OpenSSL-Exception
 */

#pragma once

#include "deskflow/IClient.h"

#include "base/Event.h"
#include "base/EventTypes.h"
#include "common/Enums.h"
#include "deskflow/ClipboardUtil.h"
#include "deskflow/IClipboard.h"
#include "net/NetworkAddress.h"

#include <climits>
#include <memory>
#include <optional>
#include <string>

class Event;
class EventQueueTimer;
namespace deskflow {
class Computer;
namespace files {
class FileChannel;
struct FileList;
class FileProgress;
} // namespace files
} // namespace deskflow
class ServerProxy;
class IDataSocket;
class ISocketFactory;
namespace deskflow {
class IStream;
}
class IEventQueue;
class Thread;
class TCPSocket;

//! Deskflow client
/*!
This class implements the top-level client algorithms for deskflow.
*/
class Client : public IClient
{
public:
  class DisconnectRequest : public EventData
  {
  public:
    enum class Kind
    {
      Disconnect,
      Refuse
    };

    DisconnectRequest(Kind kind, const char *message);
    DisconnectRequest(deskflow::core::ConnectionRefusal reason, const char *message);

    Kind kind() const
    {
      return m_kind;
    }

    deskflow::core::ConnectionRefusal refusalReason() const
    {
      return m_refusalReason;
    }

    const char *message() const
    {
      return m_message.empty() ? nullptr : m_message.c_str();
    }

  private:
    Kind m_kind = Kind::Disconnect;
    deskflow::core::ConnectionRefusal m_refusalReason = deskflow::core::ConnectionRefusal::ProtocolError;
    std::string m_message;
  };

  class FailInfo
  {
  public:
    explicit FailInfo(const char *what) : m_what(what)
    {
      // do nothing
    }
    bool m_retry = false;
    std::string m_what;
  };

public:
  /*!
  This client will attempt to connect to the server using \p name
  as its name and \p address as the server's address and \p factory
  to create the socket.  \p computer is    the local computer.
  */
  Client(
      IEventQueue *events, const std::string &name, const NetworkAddress &address, ISocketFactory *socketFactory,
      deskflow::Computer *computer
  );
  Client(Client const &) = delete;
  Client(Client &&) = delete;
  ~Client() override;

  Client &operator=(Client const &) = delete;
  Client &operator=(Client &&) = delete;

  //! @name manipulators
  //@{

  //! Connect to server
  /*!
  Starts an attempt to connect to the server.  This is ignored if
  the client is trying to connect or is already connected.
  */
  void connect(size_t addressIndex = 0);
  void setServerAddress(const NetworkAddress &address);

  //! Disconnect
  /*!
  Disconnects from the server with an optional error message.
  */
  void disconnect(const char *msg);

  //! Refuse connection
  /*!
  Disconnects from the server with an optional error message.
  Unlike disconnect this function doesn't try to use other ip addresses
  */
  void refuseConnection(deskflow::core::ConnectionRefusal reason, const char *msg);

  //! Notify of handshake complete
  /*!
  Notifies the client that the connection handshake has completed.
  */
  virtual void handshakeComplete();

  //@}
  //! @name accessors
  //@{

  //! Test if connected
  /*!
  Returns true if the client is successfully connected to the server.
  */
  //! The app asked for the server's log
  void requestServerLog();
  //! The server's log arrived: for the app
  void serverLogReceived(const std::string &text);

  bool isConnected() const;

  //! Test if connecting
  /*!
  Returns true if the client is currently attempting to connect to
  the server.
  */
  bool isConnecting() const;

  //! Get address of server
  /*!
  Returns the address of the server the client is connected (or wants
  to connect) to.
  */
  NetworkAddress getServerAddress() const;

  //! Return last resolved adresses count
  size_t getLastResolvedAddressesCount() const
  {
    return m_resolvedAddressesCount;
  }
  size_t getMaximumClipboardReceiveSizeBytes() const;

  //! Copying files with the server, when both take part
  deskflow::files::FileChannel *fileChannel() const
  {
    return m_files.get();
  }

  //@}

  // IComputer overrides
  void *getEventTarget() const final;
  bool getClipboard(ClipboardID id, IClipboard *) const override;
  void getShape(int32_t &x, int32_t &y, int32_t &width, int32_t &height) const override;
  void getCursorPos(int32_t &x, int32_t &y) const override;

  // IClient overrides
  void enter(int32_t xAbs, int32_t yAbs, uint32_t seqNum, KeyModifierMask mask, bool forScreensaver) override;
  bool leave() override;
  void setClipboard(ClipboardID, const IClipboard *) override;
  void grabClipboard(ClipboardID) override;
  void setClipboardDirty(ClipboardID, bool) override;
  void keyDown(KeyID, KeyModifierMask, KeyButton, const std::string &) override;
  void keyRepeat(KeyID, KeyModifierMask, int32_t count, KeyButton, const std::string &lang) override;
  void keyUp(KeyID, KeyModifierMask, KeyButton) override;
  void mouseDown(ButtonID) override;
  void mouseUp(ButtonID) override;
  void mouseMove(int32_t xAbs, int32_t yAbs) override;
  void mouseRelativeMove(int32_t xRel, int32_t yRel) override;
  void mouseWheel(int32_t xDelta, int32_t yDelta) override;
  void screensaver(bool activate) override;
  void resetOptions() override;
  void setOptions(const OptionsList &options) override;
  std::string getName() const override;

private:
  void saveRelativeRestorePosition();
  void sendClipboard(ClipboardID);
  //! Takes part in copying files, up to what the server accepts
  void enableFiles(uint64_t serverMaxBytes);
  //! Sends the files of a copy made here, once per copy
  void sendFiles();
  //! A copy here or elsewhere: stops sending and receiving the older one
  void filesSuperseded(const char *reason);
  //! Writes another computer's clipboard here; false if the system clipboard couldn't be opened
  bool writeClipboard(ClipboardID, const std::string &marshalled);
  //! Retries clipboard reads and writes that failed because another program held the clipboard
  void scheduleClipboardRetry();
  void handleClipboardRetry();
  void cleanupClipboardRetry();
  //! Looks for a game taking the mouse while the cursor is here, or stops looking
  void watchMouseCapture(bool watch);
  void checkMouseCapture();
  void sendMonitors();
  //! Tells the app whether the server's log can be asked for
  void reportServerLogAvailable(bool available);
  //! Tells the GUI about clipboard activity (only the clipboard, not the X11 selection)
  void reportClipboard(ClipboardID id, const deskflow::clipboard::Activity &activity) const;
  void sendEvent(deskflow::EventTypes);
  void sendConnectionFailedEvent(const char *message, const char *code = nullptr);
  void setupConnecting();
  void setupConnection();
  bool setupComputer(int16_t protocolMinor);
  void setupTimer(double timeout);
  void cleanup();
  void cleanupConnecting();
  void cleanupConnection();
  void cleanupComputer();
  void cleanupTimer();
  void cleanupStream();
  void handleConnected();
  void handleConnectionFailed(const Event &event);
  void handleConnectTimeout();
  void handleOutputError();
  void handleDisconnected();
  void handleDisconnectRequested(const Event &event);
  void handleShapeChanged();
  void handleClipboardGrabbed(const Event &event);
  void handleHello();
  void handleSuspend();
  void handleResume();
  void sendClipboardThread(void *);
  void bindNetworkInterface(IDataSocket *socket) const;

private:
  std::string m_name;
  NetworkAddress m_serverAddress;
  ISocketFactory *m_socketFactory = nullptr;
  deskflow::Computer *m_computer = nullptr;
  deskflow::IStream *m_stream = nullptr;
  EventQueueTimer *m_timer = nullptr;
  ServerProxy *m_server = nullptr;
  bool m_ready = false;
  bool m_active = false;
  bool m_suspended = false;
  bool m_connectOnResume = false;
  bool m_ownClipboard[kClipboardEnd];
  bool m_sentClipboard[kClipboardEnd];
  IClipboard::Time m_timeClipboard[kClipboardEnd];
  std::string m_dataClipboard[kClipboardEnd];
  deskflow::clipboard::EchoGuard m_echoGuard[kClipboardEnd];
  std::optional<std::string> m_pendingWrite[kClipboardEnd]; // from the server, not written yet
  bool m_pendingSend[kClipboardEnd] = {false, false};       // ours, not read yet
  EventQueueTimer *m_clipboardRetryTimer = nullptr;
  int m_clipboardRetries = 0;
  //! The server follows games that take the mouse (kOptionMouseCapture)
  bool m_watchMouseCapture = false;
  //! The server draws this computer's monitors (kOptionMonitors)
  bool m_sendMonitors = false;
  //! The server shows its log when asked (kOptionServerLog)
  bool m_serverLogAvailable = false;
  //! What the server was last told about the mouse being taken
  bool m_mouseCaptured = false;
  //! checks in a row that found the mouse taken, before the server hears of it
  int m_captureChecks = 0;
  EventQueueTimer *m_mouseCaptureTimer = nullptr;
  IEventQueue *m_events = nullptr;
  bool m_useSecureNetwork = false;
  bool m_enableClipboard = true;
  bool m_relativeMouseMoves = false;
  bool m_hasRelativeRestorePosition = false;
  int32_t m_relativeRestoreX = 0;
  int32_t m_relativeRestoreY = 0;
  size_t m_maximumClipboardSize = INT_MAX;
  size_t m_resolvedAddressesCount = 0;
  std::unique_ptr<deskflow::files::FileChannel> m_files;
  std::unique_ptr<deskflow::files::FileList> m_filesOut; // the copy being sent, for the GUI
  std::unique_ptr<deskflow::files::FileList> m_filesIn;  // the copy being received
  std::unique_ptr<deskflow::files::FileProgress> m_fileProgress;
  bool m_filesSent = false; // this computer's copy went to the server (or had no files)
};
