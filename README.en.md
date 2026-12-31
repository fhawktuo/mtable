# mtable

[简体中文](README.md) · [Interactive demo](https://fhawktuo.github.io/mtable/?lang=en) · [Downloads](https://github.com/fhawktuo/mtable/releases/latest) · [Changelog](CHANGELOG.md) · [Roadmap](ROADMAP.md)

mtable is a self-hosted collaborative database for small teams and households. Edit tasks in a grid, move cards on a board, and track deadlines on a calendar. Link customers, products, and orders to build sales dashboards from the same records.

![The mtable app switching between a task grid, a board, a Gantt chart and a household dashboard](docs/shots/mtable-tour.gif)

The full app currently uses a Chinese interface. The [English interactive sample](https://fhawktuo.github.io/mtable/?lang=en) runs entirely in your browser with fictional data. Edit a task, switch to the board, then select a bar in Summary to inspect the underlying tasks. Reload to reset.

## Quick start

For a fresh installation on Linux with Docker Compose v2, curl and OpenSSL, download the [standalone Compose file](compose.release.yml). Choose a [published version](https://github.com/fhawktuo/mtable/releases/latest) and replace the example tag below. Changes on `main` may be newer than the latest release.

```sh
mkdir mtable && cd mtable && (
  set -eu
  curl -fL https://raw.githubusercontent.com/fhawktuo/mtable/main/compose.release.yml -o compose.yml
  umask 077
  printf 'MT_VERSION=v0.1.0\nPOSTGRES_PASSWORD=%s\n' "$(openssl rand -hex 24)" > .env
  docker compose up -d --wait
  curl -fsS http://127.0.0.1:8180/readyz
)
```

Open [localhost:8180](http://127.0.0.1:8180) to set up the first administrator. Keep access local until setup is complete. On a remote machine, forward the application port over SSH. The database has no published port.

Keep `.env` private. PostgreSQL and attachments use separate named volumes. Stop with `docker compose down` and restart with `docker compose up -d`. Adding `-v` deletes volumes. Existing installations should keep their original Compose project and volume names. See the [deployment guide](docs/部署.md) and [troubleshooting notes](docs/FAQ.md).

Linux amd64 and arm64 binaries include the web UI and migrations. Follow the [download and verification guide](docs/发布.md). Supply a PostgreSQL 16 database and set `DATABASE_URL` and `MT_BIND=127.0.0.1:8080` in the working directory's `.env`. Run `./mtable` and open [localhost:8080](http://127.0.0.1:8080). PDF reports also require Chromium and suitable fonts.

## What you can do

- Import spreadsheets, paste cells, and connect tables using links, lookups, formulas and rollups.
- Work with grid, board, gallery, calendar, Gantt and form views. Share filtered views or collect submissions.
- Invite collaborators, assign permissions, discuss records, and review change history.
- Build dashboards and schedule reports. Connect workflows with webhooks, REST, per-base OpenAPI descriptions and MCP.
- Use local file storage or an S3-compatible service. LDAP is optional.

[See screenshots and examples](docs/使用示例.md) · [Browse the API index](docs/README.md#接口)

## Development

Use Rust 1.89 or newer, PostgreSQL 16, Node.js 24 and pnpm 10.31.0. To explore the full frontend with mock data, run the following commands from a checkout.

```sh
pnpm --dir web install --frozen-lockfile
pnpm --dir web dev:mock
```

For a real backend, copy `.env.example` to `.env` in a new checkout, run `docker compose up -d --wait db` and start `SQLX_OFFLINE=true cargo run --locked -p mt-server`. In a second terminal, run `pnpm --dir web dev` after installing the packages.

Read the [contributing guide](CONTRIBUTING.md) and [code of conduct](CODE_OF_CONDUCT.md). Use [private reporting](https://github.com/fhawktuo/mtable/security/advisories/new) for security issues.

## License

[Apache-2.0](LICENSE). See [NOTICE](NOTICE) and [third-party notices](THIRD_PARTY_NOTICES.txt).
