# mkv-cleaner

Lossless Rust + `mkvmerge` (MKVToolNix) container for stripping excess audio/subtitle tracks and fixing default audio flags on `/tank/media` so Samsung Tizen 4.0 (32-stream Direct Play ceiling) plays 4K Remuxes without forcing H.264 transcoding or AVPlay HLS buffer stalls.

Safe for torrent seeding on `Jay-RHEL-PC`: qBittorrent seeds from `/mnt/blue1tb` (XFS) while `/tank/media` is an independent ZFS copy (no hardlinks).

## Performance-Driven Design Decisions

1. **Trigger mode — Always-on webhook container (`--serve`, default) + daily catch-up + `--scan-all` CLI**
   - The Alpine musl Rust binary idles at ~5 MB RAM, avoids `podman run --rm` cold-start overhead, processes Sonarr/Radarr imports ~15 seconds after import, and serializes remux jobs (`MAX_CONCURRENCY=1`) so multi-GB 4K remuxes never thrash the 2×6 TB ZFS HDD mirror.
   - Includes a 24-hour background catch-up scan and one-shot `--scan-all` / `--file <path>` modes.
2. **TrueHD/DTS-only 4K Blu-rays — Hybrid `mkvmerge`-primary + on-demand audio-only `ffmpeg` EAC3 5.1 (`ADD_COMPAT_AUDIO=true`)**
   - For the ~95% of files that already contain a Tizen-compatible audio track (`eac3`/`ac3`/`aac`), `ffmpeg` is never called—pure `mkvmerge` lossless remux at disk speed.
   - Only when kept audio has zero Tizen-compatible tracks (e.g., TrueHD-only 4K Blu-rays), `ffmpeg` transcodes **audio-only** (`-vn -sn -dn -c:a eac3 -ac 6 -b:a 640k`) to a temp `.eac3` file, and `mkvmerge` performs the final mux so **Dolby Vision 8.1 + HDR10+ metadata is preserved losslessly** and Tizen 4.0 Direct Plays with zero live server transcoding. Set `ADD_COMPAT_AUDIO=false` for strictly `mkvmerge`-only operation.
3. **Existing library scope — Targeted cleaning (`CLEAN_SCOPE=needed`, default)**
   - Only remuxes files that exceed `MAX_STREAMS` (32), have a suboptimal/foreign default audio track, or lack Tizen-compatible audio—avoiding unnecessary multi-TB ZFS rewrites and snapshot bloat on already-compliant files. Set `CLEAN_SCOPE=all` to strip extra languages from every file.

## Track Rules & Safety Rails

- **Video**: Untouched (lossless copy via `mkvmerge`).
- **Audio**: Keeps English + title's original language (queried from Sonarr `:8989` / Radarr `:7878` APIs or webhook payloads). Includes `und` fallback and full-audio fallback so no file ever loses all audio.
- **Default audio**: Sets `--default-track-flag` to the best Tizen-compatible kept track (`eac3` > `ac3` > `aac`, non-commentary, highest channels) before `truehd`/`dts`.
- **Subtitles**: Keeps English subtitles only (preserves `forced` and `SDH`/`hearing_impaired` flags), capped to keep total streams `<= 32`.
- **Atomic remux & verification**: Writes to a hidden temp file in the same directory on `/tank/media`, verifies track counts and stream ceiling with `mkvmerge -J`, then atomically renames into place.
- **SQLite state tracking**: Tracks `(path, mtime_secs, size_bytes)` in `/data/mkv-cleaner.db` so unchanged files are skipped instantly on subsequent scans without invoking `mkvmerge -J`.
- **Jellyfin refresh**: Calls `POST /Library/Media/Updated` on Jellyfin (`:8096`) after atomic replacement.

## Deployment on `Jay-RHEL-PC` (`/opt/apps/mkv-cleaner/`)

```bash
cd /opt/apps/mkv-cleaner
cp .env.example .env
# Fill in SONARR_API_KEY, RADARR_API_KEY, JELLYFIN_API_KEY (keep DRY_RUN=true first)

# Build image (multi-stage --release inside container; no host NVMe target/ bloat)
podman compose build

# Preview backlog safely with DRY_RUN=true
podman compose run --rm mkv-cleaner --scan-all

# Flip DRY_RUN=false in .env, run one-time backlog pass, then start webhook listener
podman compose run --rm mkv-cleaner --scan-all
podman compose up -d
```

### Sonarr / Radarr Webhook Setup
- **Sonarr**: Settings → Connect → `+` → Webhook → URL: `http://host.containers.internal:8787/webhook/sonarr` (triggers: On Import, On Upgrade, On Rename).
- **Radarr**: Settings → Connect → `+` → Webhook → URL: `http://host.containers.internal:8787/webhook/radarr` (triggers: On Import, On Upgrade, On Rename).

## Versioning & Releases (SemVer)

`mkv-cleaner` follows Semantic Versioning (`MAJOR.MINOR.PATCH`) with optional SemVer 2.0.0 build metadata (`+GIT_SHA`):

- **Source of truth**: `version` in `Cargo.toml` (keep `APP_VERSION` in `Containerfile` in sync), with matching Git tags (`vX.Y.Z`) on `main`.
- **Building & deploying with Git SHA**:
  ```bash
  GIT_SHA=$(git rev-parse --short=7 HEAD) podman compose up -d --build
  ```
- **Checking the running version**:
  - HTTP health endpoint: `curl -s http://127.0.0.1:8787/health` (returns `status`, `version`, and `git_sha`)
  - CLI: `mkv-cleaner --version` (prints `mkv-cleaner <VERSION>+<GIT_SHA>` or `<VERSION>` when unknown)
  - Startup logs: `version` and `git_sha` fields on `"starting mkv-cleaner"`
  - OCI image labels: `podman image inspect localhost/mkv-cleaner:latest --format '{{json .Config.Labels}}'` (`org.opencontainers.image.version` and `org.opencontainers.image.revision`)
