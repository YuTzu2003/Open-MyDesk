// Open-MyDesk coordination service for Cloudflare Workers.
//
// Speaks the same WebSocket protocol as src/relay.rs (keep both in step with
// src/protocol.rs). It registers device IDs, passes on connection requests and
// swaps network addresses. Screens and input never come here: binary messages
// are refused. Connection history is not stored.
//
// Only whoever knows the whole address can use it: wss://HOST/ACCESS_KEY, to
// which the app adds /ws. scripts/deploy-signaling.ps1 makes the key.
import { DurableObject } from "cloudflare:workers";

const PROTOCOL_VERSION = 3;
const MAX_MESSAGE = 32 * 1024;
const MAX_ADDRESSES = 8;
const PENDING_MS = 60_000;
// Clients ping every 10 seconds.
const STALE_MS = 45_000;

export default {
  async fetch(request, env) {
    const { pathname } = new URL(request.url);
    if (pathname === "/healthz") return new Response("ok");
    if (pathname === "/version") return new Response(String(PROTOCOL_VERSION));
    // Without a key anyone who finds the address could use it up.
    if (!env.ACCESS_KEY) return new Response("ACCESS_KEY is not set", { status: 503 });
    const key = /^\/([^/]+)\/ws$/.exec(pathname)?.[1];
    if (!key || (await sha256(key)) !== (await sha256(env.ACCESS_KEY))) {
      return new Response("Not found", { status: 404 });
    }
    if (request.headers.get("Upgrade")?.toLowerCase() !== "websocket") {
      return new Response("WebSocket required", { status: 426 });
    }
    const hub = env.HUB.get(env.HUB.idFromName("hub"), { locationHint: "apac" });
    return hub.fetch(request);
  },
};

export class SignalingHub extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.sql = ctx.storage.sql;
    this.sql.exec(`
      CREATE TABLE IF NOT EXISTS devices (
        id TEXT PRIMARY KEY, token_sha256 TEXT NOT NULL, last_seen TEXT);
      CREATE TABLE IF NOT EXISTS sessions (
        id TEXT PRIMARY KEY, host_id TEXT NOT NULL,
        host_conn TEXT NOT NULL, controller_conn TEXT NOT NULL,
        allow_control INTEGER NOT NULL DEFAULT 0,
        approved INTEGER NOT NULL DEFAULT 0,
        active INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL);
    `);
    // Pings are answered without waking the object, so idle computers that only
    // stay online cost next to nothing.
    ctx.setWebSocketAutoResponse(
      new WebSocketRequestResponsePair('{"type":"ping"}', '{"type":"pong"}'),
    );
    // Sockets outlive the object's memory; rebuild the lookups after a wake-up.
    this.connections = new Map();
    this.online = new Map();
    for (const ws of ctx.getWebSockets()) {
      const info = ws.deserializeAttachment();
      if (!info) continue;
      this.connections.set(info.id, ws);
      if (info.deviceId) this.online.set(info.deviceId, ws);
    }
  }

  async fetch() {
    const { 0: client, 1: server } = new WebSocketPair();
    const id = crypto.randomUUID();
    this.ctx.acceptWebSocket(server);
    server.serializeAttachment({ id, deviceId: null, since: Date.now() });
    this.connections.set(id, server);
    return new Response(null, { status: 101, webSocket: client });
  }

  async webSocketMessage(ws, raw) {
    if (typeof raw !== "string") {
      return this.error(ws, "此服務只提供 P2P 協調，拒絕轉送畫面資料");
    }
    let message;
    try {
      if (raw.length > MAX_MESSAGE) throw new Error("too large");
      message = JSON.parse(raw);
    } catch {
      return this.error(ws, "Invalid control message");
    }
    const data = message?.data ?? {};
    const me = ws.deserializeAttachment().id;
    switch (message?.type) {
      case "ping":
        return this.send(ws, "pong");
      case "register_host":
        if (this.versionMatches(ws, data)) await this.register(ws, data);
        return;
      case "connect":
        if (this.versionMatches(ws, data)) await this.connect(ws, me, data);
        return;
      case "respond":
        return this.respond(me, data);
      case "session_options": {
        // The only message that passes before the host approved anything.
        const s = this.session(data.session_id);
        if (!s || s.host_conn !== me) return;
        return this.send(this.connections.get(s.controller_conn), "session_options", {
          session_id: s.id,
          password: data.password === true,
          confirm: data.confirm === true,
        });
      }
      case "session_ready":
        return this.route(me, data.session_id, "host", "session_ready", {
          host_pake_message: data.host_pake_message,
          secret_kind: data.secret_kind,
        });
      case "pake_message":
        return this.route(me, data.session_id, "controller", "pake_message", {
          message: data.message,
        });
      case "peer_endpoint":
        if (!validEndpoint(data)) return;
        return this.route(me, data.session_id, "either", "peer_endpoint", {
          addresses: data.addresses,
          certificate: data.certificate,
        });
      case "session_active":
        return this.activate(me, data.session_id);
      case "status_request":
        return this.status(ws, String(data.device_id));
      case "close_session":
        return this.closeSession(me, data.session_id, text(data.reason, 500));
      default:
        return this.error(ws, "Invalid control message");
    }
  }

  async webSocketClose(ws) {
    this.drop(ws);
  }

  async webSocketError(ws) {
    this.drop(ws);
  }

  // Runs once a minute while any session exists.
  async alarm() {
    for (const s of this.sql.exec("SELECT * FROM sessions").toArray()) {
      const alive =
        this.alive(this.connections.get(s.host_conn)) &&
        this.alive(this.connections.get(s.controller_conn));
      if (!alive) this.endSession(s, "連線中斷");
      else if (!s.active && Date.now() - s.created_at >= PENDING_MS) {
        this.endSession(s, "工作階段建立逾時");
      }
    }
    if (this.sql.exec("SELECT 1 FROM sessions LIMIT 1").toArray().length) {
      await this.ctx.storage.setAlarm(Date.now() + PENDING_MS);
    }
  }

  async register(ws, { device_id: id, token }) {
    const now = new Date().toISOString();
    if (id && token) {
      const digest = await sha256(String(token));
      const known = this.row("SELECT token_sha256 FROM devices WHERE id = ?", String(id));
      // The client matches on these two texts to register again by itself.
      if (!known) {
        return this.error(ws, "Unknown device ID; clear the saved registration and register again");
      }
      if (known.token_sha256 !== digest) {
        return this.error(ws, "Device registration token was rejected");
      }
    } else if (!id && !token) {
      token = crypto.randomUUID().replaceAll("-", "");
      const digest = await sha256(token);
      do {
        id = crypto.randomUUID().replaceAll("-", "").slice(0, 12).toUpperCase();
      } while (this.row("SELECT 1 FROM devices WHERE id = ?", id));
      this.sql.exec("INSERT INTO devices (id, token_sha256) VALUES (?, ?)", id, digest);
    } else {
      return this.error(ws, "Registration must include both device ID and token, or neither");
    }
    const previous = this.online.get(id);
    if (previous && previous !== ws) this.drop(previous);
    const info = ws.deserializeAttachment();
    if (info.deviceId && info.deviceId !== id) this.online.delete(info.deviceId);
    ws.serializeAttachment({ ...info, deviceId: id });
    this.online.set(id, ws);
    this.touch(id, now);
    this.send(ws, "registered", { device_id: id, token, protocol_version: PROTOCOL_VERSION });
  }

  async connect(ws, me, data) {
    const target = String(data.target_device_id);
    const host = this.onlineHost(target);
    if (!host) {
      return this.send(ws, "device_offline", {
        device_id: target,
        last_seen_utc: this.lastSeen(target),
      });
    }
    // A session in use makes way for the next controller once the host has
    // verified it, so only one that is still being set up blocks another.
    if (this.connecting(target)) return this.send(ws, "busy", { device_id: target });
    const id = crypto.randomUUID();
    this.sql.exec(
      `INSERT INTO sessions (id, host_id, host_conn, controller_conn, created_at)
       VALUES (?, ?, ?, ?, ?)`,
      id,
      target,
      host.deserializeAttachment().id,
      me,
      Date.now(),
    );
    this.send(host, "session_offer", {
      session_id: id,
      controller_name: text(data.controller_name, 80),
      unattended: data.unattended === true,
      file_drop: data.file_drop === true,
    });
    this.send(ws, "session_waiting", { session_id: id });
    // Keep an earlier alarm: it belongs to an older session.
    if ((await this.ctx.storage.getAlarm()) === null) {
      await this.ctx.storage.setAlarm(Date.now() + PENDING_MS);
    }
  }

  respond(me, data) {
    const s = this.session(data.session_id);
    if (!s || s.host_conn !== me) return;
    const controller = this.connections.get(s.controller_conn);
    if (data.accepted !== true) {
      this.sql.exec("DELETE FROM sessions WHERE id = ?", s.id);
      return this.send(controller, "session_rejected", {
        session_id: s.id,
        reason: text(data.reason, 500) || "被控端拒絕了連線",
      });
    }
    const allow_control = data.allow_control === true;
    this.sql.exec(
      "UPDATE sessions SET approved = 1, allow_control = ? WHERE id = ?",
      allow_control ? 1 : 0,
      s.id,
    );
    for (const ws of [this.connections.get(s.host_conn), controller]) {
      this.send(ws, "session_accepted", { session_id: s.id, allow_control });
    }
  }

  // Passes a message to the other side of a session the sender belongs to.
  route(me, sessionId, sender, type, payload) {
    const s = this.session(sessionId);
    if (!s || !s.approved) return;
    const role = s.host_conn === me ? "host" : s.controller_conn === me ? "controller" : null;
    if (!role || (sender !== "either" && sender !== role)) return;
    const peer = role === "host" ? s.controller_conn : s.host_conn;
    this.send(this.connections.get(peer), type, { session_id: s.id, ...payload });
  }

  activate(me, sessionId) {
    const s = this.session(sessionId);
    if (!s || s.host_conn !== me || !s.approved || s.active) return;
    this.sql.exec("UPDATE sessions SET active = 1 WHERE id = ?", s.id);
    for (const conn of [s.host_conn, s.controller_conn]) {
      this.send(this.connections.get(conn), "session_active", {
        session_id: s.id,
        allow_control: s.allow_control === 1,
      });
    }
  }

  status(ws, id) {
    const online = Boolean(this.onlineHost(id));
    this.send(ws, "device_status", {
      device_id: id,
      online,
      busy: online && this.busy(id),
      last_seen_utc: online ? new Date().toISOString() : this.lastSeen(id),
    });
  }

  closeSession(me, sessionId, reason) {
    const s = this.session(sessionId);
    if (!s || (s.host_conn !== me && s.controller_conn !== me)) return;
    this.endSession(s, reason, me);
  }

  endSession(s, reason, exceptConnection) {
    this.sql.exec("DELETE FROM sessions WHERE id = ?", s.id);
    for (const conn of [s.host_conn, s.controller_conn]) {
      if (conn === exceptConnection) continue;
      this.send(this.connections.get(conn), "session_ended", { session_id: s.id, reason });
    }
  }

  // Forgets a connection: closed, failed, replaced or silent for too long.
  drop(ws) {
    const info = ws.deserializeAttachment();
    try {
      ws.close(1000);
    } catch {
      // Already closed.
    }
    if (!info || !this.connections.delete(info.id)) return;
    if (info.deviceId && this.online.get(info.deviceId) === ws) {
      this.online.delete(info.deviceId);
      this.touch(info.deviceId, new Date().toISOString());
    }
    const sessions = this.sql
      .exec("SELECT * FROM sessions WHERE host_conn = ?1 OR controller_conn = ?1", info.id)
      .toArray();
    for (const s of sessions) this.endSession(s, "連線中斷", info.id);
  }

  onlineHost(id) {
    const ws = this.online.get(id);
    if (!ws) return null;
    if (this.alive(ws)) return ws;
    this.drop(ws);
    return null;
  }

  alive(ws) {
    if (!ws) return false;
    const pinged = this.ctx.getWebSocketAutoResponseTimestamp(ws)?.getTime() ?? 0;
    return Date.now() - Math.max(pinged, ws.deserializeAttachment().since) < STALE_MS;
  }

  connecting(id) {
    return Boolean(this.row("SELECT 1 FROM sessions WHERE host_id = ? AND active = 0", id));
  }

  busy(id) {
    return Boolean(this.row("SELECT 1 FROM sessions WHERE host_id = ?", id));
  }

  session(id) {
    return typeof id === "string" ? this.row("SELECT * FROM sessions WHERE id = ?", id) : null;
  }

  lastSeen(id) {
    return this.row("SELECT last_seen FROM devices WHERE id = ?", id)?.last_seen ?? null;
  }

  touch(id, now) {
    this.sql.exec("UPDATE devices SET last_seen = ? WHERE id = ?", now, id);
  }

  row(query, ...values) {
    return this.sql.exec(query, ...values).toArray()[0] ?? null;
  }

  versionMatches(ws, data) {
    if (data.protocol_version === PROTOCOL_VERSION) return true;
    this.send(ws, "version_mismatch", {
      server_version: PROTOCOL_VERSION,
      client_version: Number(data.protocol_version) || 0,
    });
    return false;
  }

  error(ws, message) {
    this.send(ws, "error", { message });
  }

  send(ws, type, data) {
    try {
      ws?.send(JSON.stringify({ type, data }));
    } catch {
      // The close handler cleans up.
    }
  }
}

function text(value, limit) {
  return typeof value === "string" ? value.slice(0, limit) : "";
}

// Same rules as p2p::valid_addresses.
function validEndpoint({ addresses, certificate }) {
  return (
    Array.isArray(addresses) &&
    addresses.length > 0 &&
    addresses.length <= MAX_ADDRESSES &&
    addresses.every(validAddress) &&
    Array.isArray(certificate) &&
    certificate.length <= 4096
  );
}

function validAddress(address) {
  const match = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3}):(\d{1,5})$/.exec(address);
  if (!match) return false;
  const [a, b, c, d, port] = match.slice(1).map(Number);
  const inRange = [a, b, c, d].every((n) => n <= 255);
  const unspecified = a + b + c + d === 0;
  return inRange && !unspecified && a < 224 && port >= 1024 && port <= 65535;
}

async function sha256(value) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value));
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}
