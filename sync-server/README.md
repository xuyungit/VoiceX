# VoiceX Sync v2 server

The relay stores encrypted envelopes in SQLite and notifies paired devices over SSE. Each device chooses its own sync categories. Upgrade the server before enabling dictionary, rule or custom prompt sync.

## First device

From this directory in a full workspace checkout, build and start the relay. Use a dedicated v2 database.

```bash
cargo build --release --locked -p voicex-sync-server
export VOICEX_SYNC_DB="$PWD/sync-v2.db"
../target/release/voicex-sync-server serve --addr 127.0.0.1:8787
```

In another terminal, point the admin commands at the same database.

```bash
export VOICEX_SYNC_DB="$PWD/sync-v2.db"
../target/release/voicex-sync-server admin create-account --label personal
../target/release/voicex-sync-server admin create-pairing-code --account <account-id>
```

Open **Settings → Sync → First setup** and enter the server URL and pairing code. Keep the recovery key private. From a paired device, generate a single-use sync code for the next device. This code contains a reusable recovery key. Share it privately. Use HTTPS for public deployments to protect device credentials in transit.

## Operations

When updating an existing unit, change `ExecStart` to the workspace release binary and keep the existing database path. Configure the executable and working directory in `deploy/voicex-sync.service` and install the unit. Copy `deploy/env.example` to `/etc/voicex-sync/env` and set the address, v2 database path and log directory. Set `VOICEX_SYNC_TRUST_PROXY=true` only when the service is accessible exclusively through a trusted reverse proxy.

```bash
systemctl daemon-reload
systemctl enable --now voicex-sync
curl --fail http://127.0.0.1:8787/healthz
journalctl -u voicex-sync -f
```

Use `admin list-devices --account <account-id>` to inspect devices and `admin revoke-device --account <account-id> --device <device-id>` to revoke a device token.

Disconnecting in Settings stops sync on that device. Its membership stays visible on other paired devices. To retire an offline device, use **Settings → Sync → Paired devices → Remove device** on another paired device after upgrading the relay and client. Removal invalidates the old token and preserves historical records and usage totals. The removed device needs a new pairing code to rejoin.

### Idle traffic and delayed updates

Configure reverse proxies to stream `GET /v2/subscribe` without buffering. The relay sends a keepalive every 20 seconds during idle periods. After 60 seconds of silence the desktop client reconnects. Local writes, remote notifications and successful reconnections trigger sync immediately, subject to retry limits.

An idle desktop client checks `GET /v2/account` every five minutes while the stream is healthy and every minute without a working stream. This check catches missed notifications. A category whose cursor matches the latest account sequence needs no `GET /v2/envelopes` request. Frequent subscriptions during idle periods can indicate a proxy timeout or buffering.

## Offline device repair

Use a consistent Sync v2 server snapshot, a copy of the paired device database and that space's recovery key. Keep the originals and choose a new output path. From the repository root, run

```sh
cargo run --locked -p voicex-core --features sync-repair --bin voicex-sync-migrate -- \
  --repair-device --server-v2 server.db --in-device-db device.db \
  --out-device-db repaired.db --recovery-key-file recovery-key.txt
```

The command verifies the space and key, replays shared edits when enabled and preserves local totals. Add `--replay-history` to recover history within the device's retention period if history sync is enabled. Check the report before using the repaired copy. The command can overwrite an existing output file or repair in place if both device paths are identical.
