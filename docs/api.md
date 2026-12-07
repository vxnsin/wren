# wren HTTP API

The web panel is built on this API, so anything you can click you can also script. It listens on the web port (`8025` by default) and speaks JSON.

## Authentication

Send a token in the `Authorization` header:

```
Authorization: Bearer wren_3f9c...
```

There are three kinds of token:

| Token | Where it comes from | Acts as |
| --- | --- | --- |
| Session | `POST /api/login` | the account that logged in, valid for 30 days |
| API token | Settings > API tokens, or `POST /api/me/tokens` | the account that created it, until revoked |
| Server token | `[web] token` in `wren.toml` or `WREN_API_TOKEN` | an admin without a mailbox of its own |

A server token has no mailbox, so mailbox endpoints need `?mailbox=address` with it, and `POST /api/send` needs a `from`.

Errors come back as `{"error": "..."}` with a 4xx or 5xx status.

## Sending

`POST /api/send`

```json
{
  "to": ["anna@example.org"],
  "cc": [],
  "bcc": [],
  "subject": "Invoice 42",
  "text": "Plain text body",
  "html": "<p>Optional HTML body</p>",
  "from_name": "Billing",
  "reply_to": "billing@example.com",
  "attachments": [
    { "filename": "invoice.pdf", "content_type": "application/pdf", "data": "<base64>" }
  ]
}
```

`from` defaults to the token's account. The server token may set any address on one of the server's domains. A logged-in admin may set the address of any other active account; the mail then goes out with that account's name and signature, its copy lands in that account's Sent folder, and the send is recorded in the send-as log. Everyone else gets 403 for an address that is not their own. Instead of the fields above you can pass `"raw"` with a complete RFC 5322 message. The answer is `{"id": "...", "recipients": 1}`. Local recipients get the mail right away; everything else goes through the queue.

## Reading mail

| Method | Path | |
| --- | --- | --- |
| GET | `/api/mailbox?category=inbox&limit=50&offset=0&q=invoice` | message summaries, newest first |
| GET | `/api/mailbox/counts` | total and unread per category |
| GET | `/api/messages/{id}` | summary, text, html, attachments; marks it read unless `?peek=1` |
| GET | `/api/messages/{id}/raw` | the message as `.eml` |
| GET | `/api/messages/{id}/attachments/{n}` | one attachment |
| PATCH | `/api/messages/{id}` | `{"category": "spam", "seen": true, "starred": false}`, any subset |
| DELETE | `/api/messages/{id}` | moves to Trash; from Trash, or with `?permanent=1`, deletes |

Categories are `inbox`, `newsletters`, `notifications`, `spam`, `sent`, `trash`, plus the account's own. `category=starred` lists starred mail. Moving a message into or out of `spam` trains the Bayes filter.

## Newsletters

| Method | Path | |
| --- | --- | --- |
| GET | `/api/newsletters` | one entry per mailing list sender |
| POST | `/api/newsletters/unsubscribe` | `{"message_id": "...", "block": false}` |

Unsubscribe answers with `method`: `one-click` (RFC 8058, done), `mail` (an unsubscribe mail was queued) or `link` (open `url` in a browser to confirm).

## Your account

| Method | Path | |
| --- | --- | --- |
| POST | `/api/login` | `{"address", "password"}`, returns `{"token", "user"}` |
| POST | `/api/logout` | ends the session |
| GET | `/api/me` | account, preferences, categories |
| PUT | `/api/me` | `{"name"}` |
| POST | `/api/me/password` | `{"current", "new"}`, ends other sessions, returns a new token |
| PUT | `/api/me/prefs` | categories, rules, blocked senders, signature, image loading |
| GET, POST | `/api/me/tokens` | list or create API tokens; `POST` takes `{"name"}` |
| DELETE | `/api/me/tokens/{id}` | revoke |

Rules look like `{"field": "from", "contains": "github.com", "category": "Dev"}`. `field` is `from`, `to` or `subject`; the first match wins.

## Administration

Admins only.

| Method | Path | |
| --- | --- | --- |
| GET | `/api/admin/overview` | counters, listeners, storage, queue size, mailboxes |
| GET | `/api/admin/update` | running version, newest release, install type, whether it can update itself |
| POST | `/api/admin/update/check` | ask GitHub now, returns the same as `GET` |
| POST | `/api/admin/update/apply` | download, verify and install the newest release, then restart |
| GET, PUT | `/api/admin/settings` | hostname, domains, aliases, catch-all, relay, spam filter, webhooks, limits |
| GET, POST | `/api/admin/users` | list, or create `{"address", "password", "name", "admin", "title", "system"}` |
| PATCH | `/api/admin/users/{address}` | `{"name", "admin", "disabled", "password", "title", "system"}`, any subset. `title` fills `{role}` in the domain signature; `system` accounts send without it |
| DELETE | `/api/admin/users/{address}` | the account goes, its mail stays |
| GET | `/api/admin/queue` | outgoing mail, pending and failed |
| POST | `/api/admin/queue/{id}/retry` | try again now |
| DELETE | `/api/admin/queue/{id}` | drop |
| GET | `/api/admin/dns?domain=example.com` | expected DNS records and what DNS returns right now |
| GET | `/api/admin/audit/send-as?limit=200` | messages admins sent as another account, newest first: `time`, `admin`, `account`, `subject`, `message_id`, `recipients` |
| GET | `/api/admin/signatures` | the signature of every domain, plus `default_html` |
| PUT | `/api/admin/signatures/{domain}` | `{"enabled", "html", "banner_width", "exclude"}`; `exclude` is a list of addresses or patterns (`no-reply@`, `*-bot@`) that never get the signature |
| PUT, DELETE | `/api/admin/signatures/{domain}/banner` | upload `{"content_type", "data"}` (PNG, JPEG or GIF, base64, up to 512 KB) or remove it; served without login at `/signature/{domain}/banner` |
| POST | `/api/admin/signatures/{domain}/preview` | `{"html", "address", "banner_width", "exclude"}`, all optional; returns the rendered `html` and `text`, and `skip` (`"system"`, `"excluded"` or null) for that address |
| POST | `/api/admin/webhooks/test` | `{"id"}`, sends a `test` event |

The relay password comes back as `********`. Sending that value back in `PUT /api/admin/settings` keeps the stored one.

## Webhooks

Each event is a `POST` with this body:

```json
{ "event": "message.received", "time": "2026-12-01T10:20:00Z", "data": { "id": "...", "mailbox": "...", "from": "...", "subject": "...", "category": "inbox", "spam_score": 0.4 } }
```

| Event | `data` |
| --- | --- |
| `message.received` | id, mailbox, from, subject, category, spam_score |
| `spam.detected` | the same, when the message landed in Spam |
| `message.sent` | queue_id, from, to, subject |
| `message.bounced` | queue_id, from, to, error |

With a secret set, `X-Wren-Signature: sha256=<hex>` carries the HMAC-SHA256 of the raw body. A hook that does not answer with 2xx gets two more tries.

## Setup

`GET /api/setup` tells whether the first admin still has to be created. `POST /api/setup` takes `{"code", "address", "password", "name", "hostname", "domains"}`. The code is printed in the log when wren starts without an admin.

`GET /health` answers `{"status":"ok"}` while the storage backend is reachable. It needs no token.
