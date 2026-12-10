-- Normalized `owner/name` for a package's declared repository.
--
-- Joining packages to repositories previously required string surgery on
-- the declared URL inside each query, which is both slow and wrong for
-- the shapes registries actually emit: git+ prefixes, .git suffixes, SSH
-- form, and deep links into a subdirectory. Normalizing once at write
-- time keeps the parsing in one tested place.
ALTER TABLE packages ADD COLUMN repo_slug TEXT;

CREATE INDEX IF NOT EXISTS idx_packages_repo_slug ON packages(repo_slug);
