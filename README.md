# Friendzone

Friendzone (`fz`) is a host-side HTTPS-intercepting network broker for running AI coding agents in VMs or containers without exposing real credentials. Real API keys, GitHub tokens, Cline OAuth sessions, and MCP OAuth tokens stay on the host; guests receive broker-generated fake tokens, selective routing, and human-reviewed write gates.

> **Security prerequisite:** Proxy settings and CA trust are not VM confinement. Before running untrusted agents, enforce egress rules outside the guest as described in [NETWORK-ISOLATION.md](NETWORK-ISOLATION.md). Guests must reach only the broker's proxy and bootstrap/MCP ports — never the loopback management UI or direct Internet.

## Documentation map

| Guide | Use it for |
| --- | --- |
| [QUICKSTART.md](QUICKSTART.md) | Step-by-step host, browser, and guest setup cheat sheet |
| [GUEST-BOOTSTRAP.md](GUEST-BOOTSTRAP.md) | Linux/Windows setup scripts, unattended Windows machine CA, selective routing, persistence, rollback |
| [NETWORK-ISOLATION.md](NETWORK-ISOLATION.md) | Host/switch egress rules, loopback/metadata protection, negative tests, console recovery |
| [ASYNC-GRAPHQL.md](ASYNC-GRAPHQL.md) | Managed Cline plugin (`friendzone_*` tools), async GraphQL, reviewed Git bundle pushes, file uploads |
| [GRAPHQL-REVIEW.md](GRAPHQL-REVIEW.md) | GitHub GraphQL AST classification, mutation review cards, per-guest comment permissions |
| [TRACING.md](TRACING.md) | Tracing commands and Cline proxy timeouts with portable Jaeger |
| [DECISIONS.md](DECISIONS.md) | Target architecture and design principles |

## Run the broker

One broker serves any number of guests:

```powershell
cargo run -- broker --proxy-addr HOST_VNIC_IP:8080 --ui-addr 127.0.0.1:8081 --bootstrap-addr HOST_VNIC_IP:8082
```

Open <http://127.0.0.1:8081>. The broker creates its CA certificate and private key under the OS local application-data directory (`friendzone/`), or under `--data-dir <path>`. The CA private key is never served over HTTP.

### Listeners and destination guards

- **Proxy (`--proxy-addr`, default `127.0.0.1:8080`):** Explicit HTTP/HTTPS proxy for guests.
- **Management UI & REST API (`--ui-addr`, default `127.0.0.1:8081`):** Privileged, unauthenticated host-only interface. The broker rejects non-loopback binds and requires a fixed port distinct from proxy and bootstrap.
- **Bootstrap & MCP (`--bootstrap-addr`, default `127.0.0.1:8082`):** Serves setup scripts, PAC file, public CA, MCP forwards, async job/upload APIs, and the opt-in trace relay. Never exposes management routes.

The proxy independently returns `403` for:

- Requests or `CONNECT` tunnels targeting the management UI port on any host or alias.
- Loopback destinations (`127.0.0.0/8`, `localhost`/`.localhost`, `::1`, IPv4-in-IPv6 loopback), except on the configured `--bootstrap-addr` port.
- GCE metadata and link-local addresses (`metadata`, `metadata.google.internal`, `169.254.169.254`, `fd20:ce::254`, `169.254.0.0/16`, `fe80::/10`) on every port.

This prevents misrouted guest loopback probes or metadata queries from hitting host services, but it is not a general LAN or DNS-rebinding guard. See [NETWORK-ISOLATION.md](NETWORK-ISOLATION.md).

### Local credential storage

API keys and broker-owned Cline/MCP OAuth records are stored in the current OS account's credential store by default: Windows Credential Manager (local-machine persistence), macOS login Keychain, or Linux Secret Service (GNOME Keyring / KWallet).

- Unlock the store before starting the broker. A missing, locked, or unavailable store stops startup with no silent plaintext fallback.
- On upgrade from plaintext `secrets.json`, stop the old broker first; the broker migrates secrets into the OS store, verifies readback, and removes `secrets.json` before starting listeners. Conflicting OS/file values stop startup rather than merging silently.
- Records are scoped to the canonical data-directory path and OS account (`os-secret-store.json` holds a version marker; `secret-store.lock` prevents concurrent writers). Copying the data directory alone does not move credentials.

Headless hosts without a login keyring (such as GCE VMs) must explicitly opt into plaintext file storage:

```sh
fz broker --secret-store=file --data-dir /var/lib/friendzone
```

`--secret-store=file` warns at startup, keeps `secrets.json`, and cannot reopen a directory already initialized for OS storage. In both modes, `friendzone-ca-key.pem` remains a filesystem secret and needs private permissions.

## Guests and policy

Guests are identified at runtime by a **unique explicit source-IP pin**, not by a proxy password or container hostname. Host/switch policy must prevent IP spoofing and give each guest a distinct address; do not put multiple guests behind one NAT address.

1. Open **Settings → Guests → Set up guest** in the UI, choose Linux or Windows, and run the downloaded setup script inside the guest account (Linux needs `curl` and Python 3; Windows needs `curl.exe` and PowerShell 5.1 or 7).
2. The guest appears in **Inbox** awaiting approval. Click **Approve + pin IP** to admit it and bind its name to its source IP. Unknown guests are denied.
3. Manage approved/killed guests, IP pins, **Cline API access**, and saved comment permissions under **Settings → Guests**.

Key guest controls:

- **Selective routing by default:** Guest setup configures a live PAC URL (Windows) and URL-scoped Git proxy rules so only configured escrow hosts route through Friendzone; other hosts go direct unless you enforce confinement externally. Windows setup also installs PowerShell profile hooks for non-PAC tools (pass `-SkipPowerShellProfile` to opt out) and trusts the CA in `CurrentUser\Root`. For unattended Windows provisioning, run `/bootstrap/windows-ca.ps1` as LocalSystem or Administrator before user setup. Close guest Cline before running setup, then restart it from the activated shell. See [GUEST-BOOTSTRAP.md](GUEST-BOOTSTRAP.md).
- **Per-guest Cline API access:** Every guest starts in **Basic** mode (inference, model catalog, and basic account reads on `api.cline.bot` and any other host pinned by a Cline credential; cloud sessions return an empty list and Hub upgrades return `403`). Switch a guest to **Full** to allow Cline Cloud REST and Hub WebSockets. Long-lived API key endpoints (`/api/v1/api-keys`, `/api/v1/organizations/{id}/api-keys`) are denied in both modes.
- **Persistence and Kill:** Approvals, IP pins, Cline API access, and kill state save atomically in `containers.json`. **Kill** reversibly rejects new connections and holds pending requests (already-forwarded connections are not severed). Unreviewed joins, logs, and traffic counts stay in memory and reset on broker restart.

### Automated test guests

Orchestrators on the broker host can manage guests through the privileged loopback REST API (`http://127.0.0.1:8081`):

| Operation | Request | Success |
| --- | --- | --- |
| Register and approve a guest | `POST /api/containers` with `{"name":"test-42","ip":"192.0.2.42"}` | `201 Created` |
| Remove a guest | `DELETE /api/containers/test-42` | `204 No Content` |
| Remove all guests | `POST /api/reset` | `204 No Content` |
| Inspect guests and audit history | `GET /api/state` | `200 OK` |

Registering a new name with an already-pinned IP atomically transfers the pin and revokes the previous owner's approval and queued work (terminate the old guest before reusing its IP). `POST /api/reset` clears all guests, pins, Cline access settings, comment permissions, and waiting reviews while preserving credentials, CA files, MCP forwards, and audit history.

For trusted automated test workloads that need unrestricted GitHub access, start the broker with:

```sh
fz broker --allow-all-github
```

This disables human review for GitHub proxy writes, GraphQL jobs, validated Git bundle pushes, and GitHub file uploads. Guest approval, IP pins, Kill, destination guards, credential substitution, Cline access limits, and Linear review remain enforced. The flag is off by default, is not persisted, and should never be used for untrusted agents.

### Local smoke test and tracing

To test the proxy locally, preapprove a `reviewer` guest pinned to `127.0.0.1` in Settings, then run:

```powershell
curl.exe --proxy http://127.0.0.1:8080 `
  --cacert "$env:LOCALAPPDATA/friendzone/friendzone-ca.pem" `
  https://example.com/
```

Friendzone shares one upstream connection pool across guests (HTTP/2 with HTTP/1.1 fallback, except exact HTTPS `api.cline.bot:443` which negotiates HTTP/1.1 only as a timeout workaround), streams provider responses without buffering, and never retries an uncertain POST. To trace commands or diagnose proxy timeouts with portable Jaeger, see [TRACING.md](TRACING.md).

## GitHub, Git, and file uploads

Without `--allow-all-github`, GitHub reads flow automatically and writes require review in **Inbox**.

- **Reads that flow:** `GET`/`HEAD`/`OPTIONS`, `git-upload-pack` (`git fetch`/`clone`), strict Git LFS `operation: "download"` batches, and parsed read-only GitHub GraphQL queries (classified by AST, not by searching for the word `mutation`).
- **Git HTTPS auth:** Guest setup configures a scoped Git credential helper for exact HTTPS `github.com` using the fake `GITHUB_TOKEN` (including Git LFS), without editing user or repo Git config. Ordinary `git push` (`POST .../git-receive-pack`) and LFS uploads remain blocked.
- **Async GraphQL and reviewed Git branch pushes:** Use the managed Cline plugin (`friendzone_submit_graphql`, `friendzone_submit_git_bundle`) installed by guest setup. GraphQL mutations and unclassified operations queue in Inbox for **Approve once** (with structured operation summaries, labeled input values, and optional per-guest comment permissions via **Allow future comments here**). For branch pushes, the guest creates a linear, single-branch Git v2 bundle rooted at an exact `base_oid` and submits it with an `expected_oid` force-with-lease; the broker validates the bundle in a private bare repository and renders the full commit messages and patch before approval. See [ASYNC-GRAPHQL.md](ASYNC-GRAPHQL.md) and [GRAPHQL-REVIEW.md](GRAPHQL-REVIEW.md).
- **File uploads:** `friendzone_upload_file` uploads an absolute guest file to GitHub (PNG, JPEG, GIF, WebP, SVG, MP4, MOV, WebM up to 10 MB; requires `uploads.github.com` pinned alongside `api.github.com`) or Linear (up to 25 MiB; requires a separate **Linear file uploads** credential pinned to `api.linear.app` / `LINEAR_API_KEY`). Approve the exact bytes and destination in Inbox to receive `url` and `markdown` for a subsequent description or comment.
- **Retry caution:** Approvals are one-shot authorization, not exactly-once delivery. If a client or tool times out, check **Inbox → Recent** (or `friendzone_list_requests`) and upstream state before retrying, and deny any stale pending request first.

## MCP forwarding

Configure streamable-HTTP MCP forwards live under **Settings → MCP servers** (or in `<data-dir>/mcp-forwards.json`), or import a server entry from host Cline settings. Select allowed guests and allowed tools explicitly; neither is granted by default, and host commands are never executed.

- Each forwarded server is exposed at `$FZ_BROKER/mcp/<name>` (case-sensitive) with no guest `Authorization` header; guests are identified by their unique IP pin.
- Upstream OAuth runs on the host (**Authorize in Friendzone** for a broker-owned OAuth session, or **Uses host Cline's credentials**). No upstream token enters the guest.
- See [QUICKSTART.md](QUICKSTART.md) for guest configuration and troubleshooting.

## Credential escrow

Add credentials under **Settings → Escrowed credentials** using a provider preset (**Anthropic**, **Cline**, **GitHub**, **Linear file uploads**, or **Custom…**). Paste the real key into the masked field; the broker generates the fake key and enforces exact-fake matching on pinned hosts (a fake sent to any non-pinned host is blocked as a leak).

For **Cline**, you can either paste a static API key or leave the key blank and click **Sign in with Cline…** to run the host-side device-code OAuth flow (the broker refreshes tokens automatically). When `CLINE_API_KEY` is present, guest setup writes a merge-safe entry in `~/.cline/data/settings/providers.json` using either an OAuth-shaped fake facade or a static fake API key so no real token enters the guest.

## Development and current scope

Run the Rust test suite (uses isolated test stores, never your real OS keyring):

```sh
cargo test --all-targets
```

**Working today:** persistent guest approval/IP pins/Kill, per-guest Cline API access (`Basic`/`Full`), searchable 10,000-event in-memory log, CONNECT interception and exact-fake credential substitution, OS credential store with explicit `--secret-store=file` headless mode, parsed GitHub GraphQL reads, one-shot write review with desktop notifications, narrow per-guest comment permissions, reviewed Git v2 bundle publication, reviewed GitHub/Linear file uploads, live MCP forwarding with host-side OAuth, Cline OAuth and static keys, selective routing, and script-only Linux/Windows guest setup.

**Not yet implemented:** shared/NATed guest identity, shareable rulesets, transparent `git push`, persistent on-disk proxy logs, stdio MCP forwarding, automatic Hyper-V/tart network provisioning, general DNS-rebinding/LAN protection, or severing already-forwarded connections on Kill. External guest egress enforcement remains required.