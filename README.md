<p align="center">
  <img src="docs/wordmark.svg" alt="wren" width="420">
</p>

<p align="center">
  Your own mail server, in one small binary.
</p>

<p align="center">
  <a href="https://github.com/vxnsin/wren/actions/workflows/ci.yml"><img src="https://github.com/vxnsin/wren/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-f59e0b" alt="MIT"></a>
  <img src="https://img.shields.io/badge/rust-2024-ea580c" alt="Rust 2024">
  <a href="https://github.com/vxnsin/wren/pkgs/container/wren"><img src="https://img.shields.io/badge/docker-ghcr.io%2Fvxnsin%2Fwren-fbbf24" alt="Docker image"></a>
</p>

---

Running your own mail usually means Postfix for SMTP, Dovecot for storage, Rspamd for spam and Roundcube for the browser, plus a weekend of config files that tie them together. wren is one process that covers what most small setups need.

You start it and open the web panel. A setup wizard asks for an admin account, the hostname and your domains, then lists the DNS records your domain needs and checks them live until each one has a tick.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshot-dark.webp">
    <img src="docs/screenshot-light.webp" alt="The wren web panel: categories on the left, the inbox in the middle, an open message on the right" width="900">
  </picture>
</p>

The Docker image is about 6 MB compressed: one static binary on an empty base image, with every storage backend built in. On the Windows machine it was written on, an idle wren used 6.6 MB of private memory.

## What it does

### Receives and sends mail

SMTP on port 25 takes incoming mail. Your own mail clients send through submission on 587 (STARTTLS) or 465 (TLS). There an account can send only from its own address or from an alias that delivers to it; wren checks both MAIL FROM and the From header and refuses anything else with a 5xx. Outgoing mail goes straight to the recipient's MX or through a smarthost such as Mailgun, SES or your provider. It waits in a queue on disk that retries for up to 48 hours, and if delivery fails for good, the bounce lands in your inbox.

### Webmail

Every account logs in with its address and password. Mail is sorted into Inbox, Newsletters, Notifications, Spam, Sent and Trash as it arrives, and you can add your own categories with rules like "from contains `github.com` goes to Dev". The reader shows HTML mail in a sandbox without scripts, blocks remote images until you allow them, and the compose window takes attachments. Right-click a message, or press and hold it on a phone, for its actions. The select button next to Reload, Ctrl- or Cmd-click and Shift-click pick several messages, and every bulk action can be undone. Pictures, PDFs and text files show a preview when you hover over them or click them.

Admins get a From picker in the compose window and can write as any other account. That mail carries the account's name and signature, lands in its Sent folder, and goes into a send-as log under Server > Accounts with the admin, the account, the time, the subject and the Message-ID. The server checks the admin rights itself, so other accounts cannot do this over the API either.

wren has no IMAP. Mail clients such as Thunderbird can send through it, and reading happens in the web panel, over the API, or in the [wren app](https://github.com/vxnsin/wren-app) for Windows, macOS, Linux, Android and iOS. The app has the same look, adds swipe gestures, notifications and a tray icon, and uses only your own login.

### Domain signature

An admin sets one HTML signature per domain under Server > Signature. wren adds it as the mail leaves, so it appears whether someone writes in the webmail or sends from Thunderbird, Outlook or a phone through port 587 or 465, and the DKIM signature covers it. Placeholders are filled in per sender: `{name}`, `{username}`, `{email}`, `{domain}`, `{role}` (set per account under Accounts) and `{banner}`. wren stores the banner and serves it from your own server, where recipients load it. The plain text version is made from the HTML, and a live preview shows the result for any account of the domain.

Each domain has a list of senders that never get it: full addresses like `news@example.com`, local parts like `no-reply@` or patterns like `*-bot@`. A `+tag` is ignored, so `no-reply@` also covers `no-reply+reset@`. The From address of the mail decides. System accounts don't get it either (mark them under Accounts; `no-reply@`, `noreply@`, `notifications@` and similar count as system on their own, also with `_` or `.` instead of `-`), and neither do automatic replies, list and bulk mail, signed or encrypted mail, or replies that already quote it.

### Spam filter

Each message gets a score from header checks, SPF, optional DNS blocklists and a Bayes filter. The Bayes filter learns from you: moving a message into Spam or out of it trains it. Every message shows its score and the reasons behind it.

Attachments get checked too. wren reads the file list of zip and gzip files without unpacking them, so a zip bomb is caught before anyone opens it. With a VirusTotal API key (Server > Spam filter) it also looks every attachment up there by its SHA-256 hash; the file itself never leaves your server. Flagged files raise the spam score and ask once more before they download. In Spam, links open a warning page first that shows where they really lead.

Mail that wren pulls from a linked Gmail, iCloud or other IMAP account goes through the same checks. Anything the provider already filed in its own spam folder lands in Spam as well, and the Bayes filter learns from it.

### Newsletters

The Newsletters view groups mail by sender. Unsubscribe uses the one-click method from RFC 8058 when the sender offers it, and otherwise sends the unsubscribe mail for you. Block a sender and their mail goes straight to Trash.

### Webhooks

`message.received`, `message.sent`, `message.bounced`, `spam.detected` and `update.available` arrive as JSON POSTs, signed with HMAC-SHA256 so you can check they came from your server.

### Updates

Every six hours wren asks GitHub for the latest release. When there is a newer one, each admin gets a message under Notifications, the panel shows the version next to the search bar, and the `update.available` webhook fires. On a plain binary install, Update under Server > Overview downloads the build for your platform, checks it against the release's SHA256SUMS, swaps the binary and restarts in place; logged-in users stay logged in. You can also let wren do that by itself. In Docker the panel tells you to pull the new image instead, because a container should not change its own files.

### Storage

Mail, users, settings and the spam filter live in one store, picked with a URL:

| Store | URL |
| --- | --- |
| Maildir on disk (default) | `maildir:./data` |
| PostgreSQL | `postgres://user:pass@host/wren` |
| MySQL, MariaDB | `mysql://user:pass@host/wren` |
| MongoDB | `mongodb://user:pass@host:27017/wren` |
| SQLite | `sqlite://wren.db` |

Redis, Dragonfly, Valkey or KeyDB can sit in front of it as a cache (`WREN_CACHE=redis://:password@host:6379/0`, `rediss://` for TLS). wren then reads messages, users and settings from the cache and only goes to the store on a miss. New mail, deletes and settings are written to both at once. Read, starred and moved flags go to the cache first and are marked dirty; a background task writes them to the store within a second and once more when wren stops. If the cache restarts without persistence, you lose at most the flag changes of that last second, because messages themselves are always written to the store. Give it a `maxmemory-policy` of `noeviction` or one of the `volatile-*` policies so it never evicts the dirty list.

Several wren instances can share one store and one cache.

## Quick start

```sh
docker run -d --name wren \
  -p 25:25 -p 587:587 -p 8025:8025 \
  -v wren-data:/data \
  ghcr.io/vxnsin/wren
```

Open `http://your-server:8025`. On the first start wren prints a setup code to its log (`docker logs wren`). The wizard asks for it, so nobody else can claim your server before you do.

With PostgreSQL and a Redis cache next to it:

```yaml
services:
  wren:
    image: ghcr.io/vxnsin/wren
    ports: ["25:25", "587:587", "465:465", "8025:8025"]
    environment:
      WREN_STORAGE: postgres://wren:secret@db/wren
      WREN_CACHE: redis://redis:6379
    volumes: [wren-data:/data]
  db:
    image: postgres:17-alpine
    environment:
      POSTGRES_USER: wren
      POSTGRES_PASSWORD: secret
    volumes: [db:/var/lib/postgresql/data]
  redis:
    image: redis:7-alpine
volumes:
  wren-data:
  db:
```

For Dragonfly, swap the Redis image for `docker.dragonflydb.io/dragonflydb/dragonfly`. The URL stays the same.

## Connecting your domain

The panel shows these records with your values filled in and checks each one against DNS. For `example.com` on a server called `mail.example.com` at `203.0.113.7`:

| Type | Name | Value |
| --- | --- | --- |
| A | `mail.example.com` | `203.0.113.7` |
| MX | `example.com` | `10 mail.example.com` |
| TXT | `example.com` | `v=spf1 mx -all` |
| TXT | `_dmarc.example.com` | `v=DMARC1; p=quarantine` |

Ask your hosting provider to set the reverse DNS (PTR) of the server's IP to `mail.example.com`. Many home and cloud IPs may not send on port 25. In that case, add a smarthost in the panel and wren hands outgoing mail to it.

## API

The panel uses the same HTTP API you can call yourself. Create a token under Settings, then:

```sh
curl -X POST http://localhost:8025/api/send \
  -H "Authorization: Bearer $WREN_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"to": ["anna@example.org"], "subject": "Hi", "text": "Sent from wren"}'
```

[docs/api.md](docs/api.md) lists every endpoint.

## Configuration

Anything that can change while wren runs is set in the panel. Ports, storage and TLS have to be known before it starts, so they come from `wren.toml` or environment variables. `wren example-config` prints a commented file.

| Variable | Default | Purpose |
| --- | --- | --- |
| `WREN_STORAGE` | `maildir:./data` | storage URL, see the table above |
| `WREN_CACHE` | off | Redis-compatible cache in front of the store |
| `WREN_CACHE_TTL` | `3600` | seconds a cached message, user or setting stays |
| `WREN_SMTP_LISTEN` | `0.0.0.0:2525` (`:25` in Docker) | incoming mail |
| `WREN_SUBMISSION_LISTEN` | off (`:587` in Docker) | your clients, STARTTLS and login required |
| `WREN_TLS_LISTEN` | off (`:465` in Docker) | your clients over TLS |
| `WREN_TLS_CERT`, `WREN_TLS_KEY` | | PEM files, e.g. from Let's Encrypt |
| `WREN_WEB_LISTEN` | `127.0.0.1:8025` (`0.0.0.0:8025` in Docker) | panel and API |
| `WREN_QUEUE_DIR` | `./queue` | outgoing mail waiting for delivery |
| `WREN_ADMIN_EMAIL`, `WREN_ADMIN_PASSWORD` | | skip the wizard on headless installs |
| `WREN_LOG` | `info` | `error`, `warn`, `info` or `debug` |

## Building

```sh
cargo build --release
```

That builds every backend. `cargo build --release --no-default-features` leaves out MongoDB and SQL for a smaller binary that still has Maildir and the cache.

## License

MIT
