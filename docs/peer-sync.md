# Peer Sync

Tendi supports continuous bidirectional synchronization of global configuration assets between two devices over a direct `ip:port` HTTP connection (such as a Tailscale IP, MagicDNS hostname, LAN IP, or SSH tunnel).

## Synced Assets

**Skills**, **Rules**, and **Prompts** are enabled by default; **MCP** and **Hooks** are opt-in (since they often contain machine-specific paths or hooks). Every category and individual item can be toggled in `Settings → Developer → Sync → Configure → Items`:

- **Skills** (global non-system skill installations, synced incrementally per file SHA-256)
- **Rules** (global rules files)
- **Prompts** (Tendi prompt library records)
- **MCP** (opt-in; global writable server entries, merged per entry without overwriting local config fields)
- **Hooks** (opt-in; global writable hook entries, merged per entry)

## Roles & Conflict Resolution

- **Main**: Opens a dedicated sync HTTP listener (default `0.0.0.0:17890`) authenticated with a 256-bit Bearer token. Keeps the local RPC port (`127.0.0.1:5189`) loopback-only.
- **Peer**: Connects to Main's `ip:port` using the token and runs a background 3-way reconcile loop with long-poll change notifications.

When both devices are online:
- Non-conflicting edits, additions, and deletions merge automatically in both directions.
- If the same item is modified concurrently on both devices, **Main wins automatically** and the peer's previous local copy is archived under `sync-conflicts/`.

## CLI

```sh
# On the Main Mac (prints token and ready-to-copy tendi-sync:// pair links)
tendi sync main --listen 0.0.0.0:17890

# On the Peer Mac: discover online main devices (LAN Bonjour + Tailscale)
tendi sync discover

# Connect using either host:port + token or a single pair URI
tendi sync peer tendi-sync://100.64.0.1:17890#<token>
tendi sync peer 100.64.0.1:17890 --token <token>

# Inspect status or disable
tendi sync status
tendi sync off
```
