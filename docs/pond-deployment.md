# Deploying ROI to Pond

Investigation only. Nothing here has been applied to the server, and
deployment needs an explicit go-ahead.

Pond is the NixOS VPS at the `pond` SSH alias, managed from
`~/dev/pond-nix`. That repository is the source of truth: a service is
defined by a checked-in module, not by files edited on the server.

## Fit

ROI is a close match for how Pond already runs Rust services.

| | Measured |
|---|---|
| Binary | 18 MB, single file |
| Resident memory | 15 MB running with one worker |
| Static assets | Embedded, including HTMX; no asset directory |
| Database | One SQLite file |
| Server headroom | 2.0 GB RAM available, 27 GB disk free |

`services/albo.nix` is the template to follow. Same shape: one Rust
binary, SQLite state in `/var/lib`, templates compiled in, config
written by Nix into the store, traffic through Caddy on loopback.

## What has to exist first

**A release artifact.** ROI has `ci.yml` but no release workflow. Pond
pins a tarball from a GitHub release and
`pond-nix/scripts/update-service.sh` bumps the version and hash
automatically, so the artifact must match that convention exactly:
a tag `v<version>`, an asset named `roi.tar.gz`, containing the bare
binary at the archive root. `ducks/albo`'s `release.yml` is the model.

**A GitHub token on the server.** This is the one way ROI differs from
every service Pond currently runs. Collection needs an authenticated
token, and 60 unauthenticated requests per hour is not enough for a
single account. Pond has one precedent for this,
`services/cfgs-dev.nix`, which reads `EnvironmentFile` from a path under
`/var/lib` that is not in Git.

The token should be a fine-grained one with public read access only. ROI
never needs private repository access, and giving it one would be
actively wrong given it filters private data out.

**A hostname and DNS.** The brief proposes
`return-on-inference.dev`, which resolves to nothing today.
`roi.jakegoldsborough.com` is also free. An existing domain
such as a subdomain of `jakegoldsborough.com` would avoid a purchase.
Either way a DNS record is needed before Caddy can get a certificate,
and `~/dev/namecom-cli/namecom` is the existing tool for that.

## The module

A sketch, following `albo.nix`. Port 3011 is free, verified against the
live server's listeners rather than against the repository: Pond is
currently serving on 2019, 3000 to 3006, 3010, 3067 to 3069, 5432, 8000,
8081 to 8089 and 9000.

```nix
{ pkgs, ... }:

let
  roiToml = pkgs.writeText "roi.toml" ''
    database = "/var/lib/roi/roi.db"
    user_agent = "roi/0.1 (+https://github.com/ducks/roi)"
    sources = ["github", "crates.io", "npm", "pypi", "rubygems"]
    default_baseline = 2025
    default_comparison = 2026
    maintenance_commit_threshold = 3
    language_byte_threshold = 0.05
  '';

  roi = pkgs.stdenv.mkDerivation {
    pname = "roi";
    version = "...";
    src = pkgs.fetchzip {
      url = "https://github.com/ducks/roi/releases/download/v.../roi.tar.gz";
      hash = "...";
      stripRoot = false;
    };
    nativeBuildInputs = [ pkgs.autoPatchelfHook ];
    buildInputs = [ pkgs.stdenv.cc.cc.lib ];
    installPhase = ''install -Dm755 roi "$out/bin/roi"'';
  };
in
{
  users.users.roi = {
    isSystemUser = true;
    group = "roi";
    home = "/var/lib/roi";
    createHome = true;
  };
  users.groups.roi = { };

  systemd.services.roi = {
    description = "ROI - Return on Inference";
    after = [ "network-online.target" ];
    wants = [ "network-online.target" ];
    wantedBy = [ "multi-user.target" ];
    restartTriggers = [ roi roiToml ];

    serviceConfig = {
      Type = "simple";
      User = "roi";
      Group = "roi";
      WorkingDirectory = "/var/lib/roi";
      StateDirectory = "roi";
      # The token is the only secret and never enters Git.
      EnvironmentFile = "/var/lib/roi/secrets.env";
      ExecStart =
        "${roi}/bin/roi --config ${roiToml} serve --bind 127.0.0.1:3011 --workers 1";
      Restart = "on-failure";
      RestartSec = "2s";

      NoNewPrivileges = true;
      PrivateTmp = true;
      ProtectHome = true;
      ProtectSystem = "strict";
      ReadWritePaths = [ "/var/lib/roi" ];
    };
  };

  environment.systemPackages = [ roi ];
}
```

One worker is right to start. The binding constraint is the GitHub API
quota, not concurrency, so more workers shorten wall-clock time without
increasing what can be collected per hour.

## Caddy

One entry in `services/caddy.nix`, matching the existing style:

```nix
"roi.jakegoldsborough.com" = {
  extraConfig = ''
    reverse_proxy localhost:3011
  '';
};
```

Caddy sets `X-Forwarded-For`, which ROI uses to identify a client for
rate limiting. Without it every visitor shares one bucket, so this is
load-bearing rather than cosmetic.

## Backups, and a gap worth fixing

Add `/var/lib/roi` to `statePaths` in `services/backups.nix`.

That is where an existing problem becomes visible. The repository's own
guidance says to take a consistent SQLite backup before copying WAL
databases, but restic currently copies `/var/lib/albo` and the
GoatCounter state directories live. Copying a WAL database mid-write can
capture a torn state, so those snapshots may not restore cleanly.

ROI would inherit the same flaw. The fix is small, a `backupPrepareCommand`
running `sqlite3 <db> ".backup <db>.bak"` for each SQLite service, with
restic shipping the `.bak` file. Worth doing for albo and GoatCounter at
the same time, but it is a separate change and should not ride along
with a new service deployment.

Verified locally that the backup command works and preserves all 1,171
events in the ROI database.

## Cost

Measured, not estimated. See `operating-costs.md`.

The reference account cost 634 GitHub API requests and about 135 seconds
for a full three-period collection, producing a 1.4 MB database. Request
cost scales with repository count, so one token's 5,000 hourly budget
covers roughly 190 small accounts or 7 very large ones.

A public instance is therefore quota-bound, not hardware-bound. At 1,000
developers the storage is around 600 MB and the API time around 21
hours. Pond has the disk; the limit is the token.

## Decisions needed before deploying

1. **Hostname.** A subdomain of an existing domain, or register
   `return-on-inference.dev`. Registering a domain needs approval.
2. **Public or private.** A public instance invites anyone to queue
   collection against your API quota. The existing protections are a
   per-visitor rate limit, a global queue cap, job deduplication and
   cache-first lookup, but the quota is still finite and shared. Running
   it unlisted first is the lower-risk option.
3. **Whether to seed the dataset.** The research page publishes nothing
   below five comparable accounts, so a fresh instance shows only the
   methodology until it has been used.

## Order of work

1. Add `release.yml` to ROI, modelled on albo's, producing `roi.tar.gz`.
2. Tag a release and confirm the asset builds.
3. Branch `pond-nix`, add `services/roi.nix`, the Caddy entry, the
   import in `configuration.nix` and the backup path.
4. Create the DNS record for the chosen hostname.
5. Place the token at `/var/lib/roi/secrets.env` on the server, outside
   Git, readable only by the service user.
6. Merge to main, push, then `make deploy`, which pulls that exact
   revision on Pond and runs the checked-in activation script.
7. Verify: systemd active, loopback HTTP, public TLS, the landing page,
   a real collection through the queue, and `/var/lib/roi` present in
   the next restic run.

Steps 1 and 2 happen in this repository; 3 onward in `pond-nix`.
