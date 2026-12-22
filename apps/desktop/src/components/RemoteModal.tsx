import { useCallback, useEffect, useState } from "react";
import { Check, Copy, RefreshCw, ShieldCheck, Smartphone, Trash2 } from "lucide-react";
import QRCode from "qrcode";
import { api } from "../lib/api";
import type { RemoteDevice, RemotePairCode, RemoteStatus } from "../lib/types";

function formatShortDate(iso: string): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

interface RemoteModalProps {
  status: RemoteStatus | null;
  onStatusChange: (next: RemoteStatus) => void;
  onOpenCloudLogin: () => void;
  onNotify: (msg: string) => void;
  onClose: () => void;
}

export function RemoteModal({
  status,
  onStatusChange,
  onOpenCloudLogin,
  onNotify,
  onClose,
}: RemoteModalProps) {
  const [pair, setPair] = useState<RemotePairCode | null>(null);
  const [qrDataUrl, setQrDataUrl] = useState("");
  const [loading, setLoading] = useState(false);
  const [toggling, setToggling] = useState(false);
  const [devices, setDevices] = useState<RemoteDevice[]>([]);
  const [devicesLoading, setDevicesLoading] = useState(false);
  const [revokingJti, setRevokingJti] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [copiedField, setCopiedField] = useState<"code" | "link" | null>(null);

  const loadDevices = useCallback(async () => {
    setDevicesLoading(true);
    try {
      const res = await api.remoteDevices();
      setDevices(Array.isArray(res.devices) ? res.devices : []);
    } catch {
      /* non-fatal if relay temporarily unreachable */
    } finally {
      setDevicesLoading(false);
    }
  }, []);

  const generateCode = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      const res = await api.remotePair();
      setPair(res);
      const url = await QRCode.toDataURL(res.qr_uri, {
        margin: 2,
        width: 360,
        errorCorrectionLevel: "M",
        color: { dark: "#131715", light: "#ffffff" },
      });
      setQrDataUrl(url);
      const fresh = await api.remoteStatus();
      onStatusChange(fresh);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not generate pairing code");
    } finally {
      setLoading(false);
    }
  }, [onStatusChange]);

  useEffect(() => {
    if (status?.signed_in && status.enabled && !pair) {
      void generateCode();
    }
  }, [status?.signed_in, status?.enabled, pair, generateCode]);

  useEffect(() => {
    if (status?.signed_in) {
      void loadDevices();
    } else {
      setDevices([]);
    }
  }, [status?.signed_in, status?.connected_clients, loadDevices]);

  async function handleRevokeDevice(dev: RemoteDevice) {
    setRevokingJti(dev.jti);
    setError("");
    try {
      await api.remoteRevokeDevice(dev.jti);
      setDevices((prev) => prev.filter((d) => d.jti !== dev.jti));
      const fresh = await api.remoteStatus();
      onStatusChange(fresh);
      onNotify(`Revoked ${dev.device_name || "paired phone"}`);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed revoking phone");
    } finally {
      setRevokingJti(null);
    }
  }

  async function handleToggle(nextEnabled: boolean) {
    setToggling(true);
    setError("");
    try {
      const fresh = await api.remoteToggle(nextEnabled);
      onStatusChange(fresh);
      if (!nextEnabled) {
        setPair(null);
        setQrDataUrl("");
      }
      onNotify(nextEnabled ? "Remote mobile bridge enabled" : "Remote mobile bridge paused");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed toggling remote bridge");
    } finally {
      setToggling(false);
    }
  }

  function copyValue(val: string, field: "code" | "link", label: string) {
    navigator.clipboard?.writeText(val).catch(() => {});
    setCopiedField(field);
    onNotify(label);
    window.setTimeout(() => setCopiedField((cur) => (cur === field ? null : cur)), 1800);
  }

  const isSignedIn = Boolean(status?.signed_in);
  const isEnabled = status?.enabled !== false;
  const isConnected = Boolean(status?.connected);
  const clients = status?.connected_clients ?? 0;

  return (
    <div className="modal-backdrop" onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal-card" style={{ maxWidth: 520 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "baseline" }}>
          <div>
            <div style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--accent-pine)", fontWeight: 600 }}>
              REMOTE MOBILE COMPANION · iOS &amp; ANDROID
            </div>
            <h2 style={{ margin: "4px 0 0", fontFamily: "var(--font-serif)", fontWeight: 400, fontSize: 28 }}>
              Control from your phone
            </h2>
          </div>
          <button type="button" className="ghost-btn" onClick={onClose}>
            Close
          </button>
        </div>

        {/* Live connection status strip */}
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            padding: "10px 0",
            borderTop: "1px solid var(--border-secondary)",
            borderBottom: "1px solid var(--border-secondary)",
            gap: 12,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 9, minWidth: 0 }}>
            <span
              style={{
                width: 8,
                height: 8,
                borderRadius: "50%",
                flexShrink: 0,
                background: !isSignedIn || !isEnabled
                  ? "var(--ink-muted)"
                  : isConnected
                    ? "var(--accent-pine)"
                    : "var(--accent-amber, #b7791f)",
              }}
            />
            <div style={{ minWidth: 0 }}>
              <div style={{ fontSize: 13.5, fontWeight: 500, color: "var(--ink-primary)" }}>
                {!isSignedIn
                  ? "Sign in required"
                  : !isEnabled
                    ? "Bridge paused"
                    : isConnected
                      ? `Online · ${status?.host_name || "This Mac"}`
                      : "Connecting to relay…"}
              </div>
              <div style={{ fontFamily: "var(--font-mono)", fontSize: 11.5, color: "var(--ink-muted)" }}>
                {isConnected
                  ? clients === 0
                    ? "No phone attached yet"
                    : `${clients} ${clients === 1 ? "phone" : "phones"} connected live`
                  : status?.last_error || status?.relay_url || "Outbound TLS WebSocket"}
              </div>
            </div>
          </div>

          {isSignedIn && (
            <button
              type="button"
              className="ghost-btn"
              disabled={toggling}
              onClick={() => void handleToggle(!isEnabled)}
              style={{ height: 30, fontSize: 12.5, flexShrink: 0 }}
            >
              {isEnabled ? "Pause bridge" : "Enable bridge"}
            </button>
          )}
        </div>

        {!isSignedIn ? (
          <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
            <p style={{ margin: 0, fontSize: 14, color: "var(--ink-secondary)", lineHeight: 1.56 }}>
              Sign in to One AI Cloud to pair your Android or iOS companion app over an outbound encrypted relay, zero
              open ports, works over 5G and corporate Wi-Fi.
            </p>
            <div style={{ display: "flex", justifyContent: "flex-end" }}>
              <button
                type="button"
                className="send-btn"
                onClick={() => {
                  onClose();
                  onOpenCloudLogin();
                }}
              >
                Sign in to One AI Cloud →
              </button>
            </div>
          </div>
        ) : !isEnabled ? (
          <p style={{ margin: 0, fontSize: 14, color: "var(--ink-secondary)", lineHeight: 1.56 }}>
            Remote access is currently paused. Enable the bridge above to reconnect this Mac to One AI Remote Relay and
            pair mobile devices.
          </p>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
            <div style={{ display: "flex", gap: 18, alignItems: "center" }}>
              {/* Scannable QR Code (scaled to fit cleanly with full quiet zone) */}
              <div
                style={{
                  width: 184,
                  height: 184,
                  flexShrink: 0,
                  background: "#ffffff",
                  border: "1px solid var(--border-primary)",
                  borderRadius: 8,
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "center",
                  overflow: "hidden",
                  padding: 4,
                }}
              >
                {loading && !qrDataUrl ? (
                  <span style={{ fontFamily: "var(--font-mono)", fontSize: 12, color: "#666" }}>Generating…</span>
                ) : qrDataUrl ? (
                  <img
                    src={qrDataUrl}
                    alt="Pairing QR code"
                    style={{
                      width: "100%",
                      height: "100%",
                      display: "block",
                      objectFit: "contain",
                      imageRendering: "pixelated",
                    }}
                  />
                ) : (
                  <Smartphone size={32} style={{ color: "#888" }} />
                )}
              </div>

              {/* Single-use 6-char code & actions */}
              <div style={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column", gap: 10 }}>
                <div style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--ink-muted)", letterSpacing: "0.06em" }}>
                  SINGLE-USE PAIRING CODE · 10 MIN
                </div>
                <div
                  style={{
                    fontFamily: "var(--font-mono)",
                    fontSize: 28,
                    fontWeight: 600,
                    letterSpacing: "0.1em",
                    color: "var(--accent-pine)",
                    lineHeight: 1.15,
                  }}
                >
                  {pair?.code || (loading ? "ONE-••••••" : "-")}
                </div>
                <div style={{ fontSize: 13, color: "var(--ink-secondary)", lineHeight: 1.5 }}>
                  Open <strong>One AI Harness</strong> on Android or iOS, scan the QR code or enter this code.
                </div>

                <div style={{ display: "flex", flexWrap: "wrap", gap: 8, marginTop: 2 }}>
                  <button
                    type="button"
                    className="ghost-btn"
                    disabled={!pair}
                    onClick={() => pair && copyValue(pair.code, "code", "Copied pairing code")}
                    style={{ height: 30, fontSize: 12.5, display: "inline-flex", alignItems: "center", gap: 5 }}
                  >
                    {copiedField === "code" ? <Check size={13} /> : <Copy size={13} />}
                    Copy code
                  </button>
                  <button
                    type="button"
                    className="ghost-btn"
                    disabled={!pair}
                    onClick={() => pair && copyValue(pair.qr_uri, "link", "Copied pairing link")}
                    style={{ height: 30, fontSize: 12.5, display: "inline-flex", alignItems: "center", gap: 5 }}
                  >
                    {copiedField === "link" ? <Check size={13} /> : <Copy size={13} />}
                    Copy link
                  </button>
                  <button
                    type="button"
                    className="ghost-btn"
                    disabled={loading}
                    onClick={() => void generateCode()}
                    style={{ height: 30, fontSize: 12.5, display: "inline-flex", alignItems: "center", gap: 5 }}
                  >
                    <RefreshCw size={13} />
                    New
                  </button>
                </div>
              </div>
            </div>

            {error && <div style={{ color: "var(--accent-error)", fontSize: 13 }}>{error}</div>}

            {/* Paired Phones list with instant 1-click revoke */}
            <div
              style={{
                borderTop: "1px solid var(--border-secondary)",
                paddingTop: 12,
                display: "flex",
                flexDirection: "column",
                gap: 8,
              }}
            >
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
                <span
                  style={{
                    fontFamily: "var(--font-mono)",
                    fontSize: 11,
                    color: "var(--ink-muted)",
                    letterSpacing: "0.06em",
                  }}
                >
                  PAIRED PHONES ({devices.length})
                </span>
                <button
                  type="button"
                  className="ghost-btn"
                  disabled={devicesLoading}
                  onClick={() => void loadDevices()}
                  style={{ height: 24, fontSize: 11.5, padding: "0 6px" }}
                >
                  {devicesLoading ? "Refreshing…" : "Refresh"}
                </button>
              </div>
              {devices.length === 0 ? (
                <div style={{ fontSize: 12.5, color: "var(--ink-muted)" }}>
                  {devicesLoading ? "Loading paired devices…" : "No phones paired yet. Scan the QR code above."}
                </div>
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: 6, maxHeight: 148, overflowY: "auto" }}>
                  {devices.map((dev) => {
                    const pairedOn = formatShortDate(dev.created_at);
                    const busy = revokingJti === dev.jti;
                    return (
                      <div
                        key={dev.jti}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 10,
                          padding: "7px 10px",
                          border: "1px solid var(--border-secondary)",
                          borderRadius: 7,
                          background: "var(--bg-secondary)",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                          <span
                            style={{
                              width: 7,
                              height: 7,
                              borderRadius: "50%",
                              flexShrink: 0,
                              background: dev.online ? "var(--accent-pine)" : "var(--ink-muted)",
                            }}
                          />
                          <div style={{ minWidth: 0 }}>
                            <div
                              style={{
                                fontSize: 13,
                                fontWeight: 500,
                                color: "var(--ink-primary)",
                                whiteSpace: "nowrap",
                                overflow: "hidden",
                                textOverflow: "ellipsis",
                              }}
                            >
                              {dev.device_name || "Mobile Companion"}
                            </div>
                            <div style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--ink-muted)" }}>
                              {dev.online
                                ? "Connected live"
                                : pairedOn
                                  ? `Paired ${pairedOn}`
                                  : "Offline"}
                            </div>
                          </div>
                        </div>
                        <button
                          type="button"
                          className="ghost-btn"
                          disabled={busy}
                          onClick={() => void handleRevokeDevice(dev)}
                          style={{
                            height: 26,
                            fontSize: 12,
                            color: "var(--accent-error)",
                            display: "inline-flex",
                            alignItems: "center",
                            gap: 4,
                            flexShrink: 0,
                          }}
                          title="Immediately disconnect and revoke this phone's access"
                        >
                          <Trash2 size={12} />
                          {busy ? "Revoking…" : "Revoke"}
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            <div
              style={{
                display: "flex",
                alignItems: "center",
                gap: 7,
                fontSize: 12,
                color: "var(--ink-muted)",
                paddingTop: 4,
              }}
            >
              <ShieldCheck size={14} style={{ color: "var(--accent-pine)", flexShrink: 0 }} />
              <span>
                Outbound TLS only · Zero open ports · Allowlisted thread actions only
              </span>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
