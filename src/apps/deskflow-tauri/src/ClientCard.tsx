import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "./i18n";
import type { DiscoveredHost, Overview } from "./types";

interface ClientCardProps {
  overview: Overview;
  running: boolean;
  busy: boolean;
  onSave: (host: string) => void;
  onConnect: (id: string) => void;
}

export function ClientCard({ overview, running, busy, onSave, onConnect }: ClientCardProps) {
  const { remoteHost, port, tlsEnabled } = overview;
  const [value, setValue] = useState(remoteHost);
  const [hosts, setHosts] = useState<DiscoveredHost[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => setValue(remoteHost), [remoteHost]);
  const dirty = value.trim() !== remoteHost && value.trim() !== "";

  async function search() {
    setSearching(true);
    setHosts(null);
    setError(null);
    try {
      setHosts(await invoke<DiscoveredHost[]>("discover_hosts"));
    } catch (error) {
      setError(String(error));
    } finally {
      setSearching(false);
    }
  }

  return (
    <section className="card">
      <h3>{t("app.client.title")}</h3>
      <div className="client-discovery">
        <button type="button" className={`btn ${remoteHost ? "btn--secondary" : "btn--primary"}`} onClick={search} disabled={busy || searching}>
          {t("app.client.discovery.search")}
        </button>
        <div className="muted small" role="status">
          {searching && t("app.client.discovery.searching")}
          {hosts?.length === 0 && t("app.client.discovery.empty")}
        </div>
        {error && <p className="alert alert--warn" role="alert">{error}</p>}
        {hosts && hosts.length > 0 && (
          <ul className="client-hosts" aria-label={t("app.client.discovery.results")}>
            {hosts.map((host) => {
              const mismatch = host.tlsEnabled !== tlsEnabled;
              const status = !host.reachable ? "unreachable" : mismatch ? "tlsMismatch" : host.tlsEnabled ? "tls" : "plaintext";
              return (
                <li key={host.id} className="client-host">
                  <div className="client-host__description">
                    <strong>{host.name}</strong>
                    <span className="muted small">{host.address} · {t(`app.client.discovery.${status}`)}</span>
                  </div>
                  {host.reachable && !mismatch && (
                    <button
                      type="button"
                      className="btn btn--primary"
                      aria-label={t("app.client.discovery.connectTo", { name: host.name, address: host.address })}
                      disabled={busy}
                      onClick={() => onConnect(host.id)}
                    >
                      {t("app.client.discovery.connect")}
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>
      <form
        className="field-row"
        onSubmit={(event) => {
          event.preventDefault();
          if (dirty && !busy) onSave(value.trim());
        }}
      >
        <label className="field">
          <span className="field__label">{t("app.client.address.label")}</span>
          <input value={value} onChange={(event) => setValue(event.target.value)} placeholder={t("app.client.address.placeholder")} spellCheck={false} />
        </label>
        <button className={`btn ${dirty ? "btn--primary" : "btn--secondary"}`} type="submit" disabled={!dirty || busy}>
          {running ? t("app.client.saveAndReconnect") : t("common.save")}
        </button>
      </form>
      <p className="muted small">{t("app.client.port", { port })}</p>
    </section>
  );
}
