# Deployment

Target is one modest server: a single binary, a SQLite file, and a
reverse proxy. No broker, no orchestrator, no managed services.

## Requirements

- A Linux host with 1 GB of RAM and a few gigabytes of disk.
- A GitHub token. Without one, collection is disabled and only existing
  reports are served.
- A reverse proxy terminating TLS.

## Configuration

Copy `roi.example.toml` and edit it. Nothing about a particular account,
year, or deployment is compiled in.

| Variable | Required | Purpose |
|---|---|---|
| `ROI_GITHUB_TOKEN` | for collection | GitHub API token. `GITHUB_TOKEN` and `GH_TOKEN` also work. |
| `RUST_LOG` | no | Log filter, for example `roi=info`. |

The token is read only from the environment. It is never accepted as a
command-line argument, because arguments appear in the process list and
shell history, and it is never sent to a browser.

## Running

```sh
export ROI_GITHUB_TOKEN=...
roi serve --bind 127.0.0.1:3000 --workers 1
```

Workers run in the same process as the server. One is enough at first:
the binding constraint is the API quota, not concurrency, so more workers
shorten wall clock time without increasing how much can be collected per
hour.

### systemd

```ini
[Unit]
Description=ROI
After=network-online.target

[Service]
Type=simple
User=roi
WorkingDirectory=/var/lib/roi
Environment=RUST_LOG=roi=info
EnvironmentFile=/etc/roi/env
ExecStart=/usr/local/bin/roi serve --bind 127.0.0.1:3000 --workers 1
Restart=on-failure
RestartSec=5

# The service needs its data directory and nothing else.
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/roi

[Install]
WantedBy=multi-user.target
```

Put the token in `/etc/roi/env` as `ROI_GITHUB_TOKEN=...`, owned by root
and mode 600.

A restart is safe mid-collection. Jobs are held by a time-bounded lease,
so an interrupted job becomes claimable again once its lease expires
rather than being stranded.

### Caddy

```caddy
return-on-inference.dev {
	reverse_proxy 127.0.0.1:3000

	header {
		Strict-Transport-Security "max-age=31536000; includeSubDomains"
		X-Content-Type-Options "nosniff"
		Referrer-Policy "strict-origin-when-cross-origin"
		# Everything is served from this origin: HTMX is vendored, so no
		# third-party script or style source is needed.
		Content-Security-Policy "default-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'"
	}

	encode gzip zstd
}
```

Caddy sets `X-Forwarded-For`, which ROI uses to identify a client for
rate limiting. Without it every visitor would share one bucket.

### Container

```sh
docker run -d --name roi \
  -e ROI_GITHUB_TOKEN="$TOKEN" \
  -v roi-data:/home/roi/data \
  -p 127.0.0.1:3000:3000 \
  roi:latest serve --bind 0.0.0.0:3000 --database /home/roi/data/roi.db
```

The image runs unprivileged. A bind mount from the host keeps the host's
ownership, so add `--user $(id -u):$(id -g)` if you mount a host
directory rather than a named volume.

## Backups

The database is one file plus its write-ahead log. Use SQLite's own
backup command rather than copying the file, which can capture a torn
write:

```sh
sqlite3 /var/lib/roi/roi.db ".backup '/var/backups/roi-$(date +%F).db'"
```

### Restore

```sh
systemctl stop roi
cp /var/backups/roi-2026-12-09.db /var/lib/roi/roi.db
rm -f /var/lib/roi/roi.db-wal /var/lib/roi/roi.db-shm
chown roi:roi /var/lib/roi/roi.db
systemctl start roi
```

Migrations run automatically at startup and are forward-only, so a
restored older database is brought up to date. A newer database restored
onto an older binary is not supported.

## Monitoring

`/healthz` returns queue depth and whether collection is enabled. It
reveals no credentials or account details, so it is safe to expose to a
monitoring system.

```sh
curl -s localhost:3000/healthz
```

```json
{"status":"ok","queue_depth":0,"collection_enabled":true,"methodology_version":1}
```

Operational commands:

```sh
roi jobs list                      # queue depth and job states
roi jobs retry JOB_ID              # requeue a failed job
roi research summary               # dataset size and whether it can publish
```

## Pausing collection

Run with `--workers 0`. Existing reports stay readable and the site
explains that collection is unavailable, so a quota problem does not take
the service down.

## Honouring a removal request

```sh
roi jobs exclude <login> --reason "owner request"
roi jobs exclude <login> --reason "owner request" --withdraw-snapshots
```

This cancels any in-flight collection, blocks future searches, stops
serving the account's reports, and removes it from future aggregates. A
minimal suppression record is kept, because without it the next
anonymous search would simply re-add the account.

## Cost

See `operating-costs.md`. The short version: the GitHub API quota is the
binding constraint, not the hardware. One token's hourly budget covers
roughly 190 small accounts or 7 very large ones.
