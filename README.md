# Prysm Note

An AI task manager with a 3-pane interface: sidebar navigation, a zoomable 100-year timeline, and an
AI chat that creates, updates and completes real tasks. Plans, notes, habits, watchlists and
(optional) finance live in one workspace.

- Frontend: Next.js 15 App Router, React 18, TypeScript, Tailwind, Zustand, `@dnd-kit`
- Backend: Rust (axum + tokio + sqlx) in a cargo workspace
- Data: PostgreSQL 16 with pgvector; Redis optional
- AI: OpenAI, Google Gemini, DeepSeek, OpenRouter or hosted PrysmAI through one adapter (BYOK)

## Self-host with published images

The open-core build is published to Docker Hub on every release:

```bash
curl -O https://raw.githubusercontent.com/MaxV16/PrysmNoteCommunity/main/docker-compose.community.yml
curl -O https://raw.githubusercontent.com/MaxV16/PrysmNoteCommunity/main/docker/db/init.sql
curl -O https://raw.githubusercontent.com/MaxV16/PrysmNoteCommunity/main/docker/db/zz-init-roles.sh
docker compose -f docker-compose.community.yml up -d
# http://localhost:3000
```

The defaults are development defaults. Before exposing it, set `JWT_SECRET_KEY`, `ENCRYPTION_KEY`,
the database passwords, `CORS_ORIGINS` and `APP_ORIGIN`. `NEXT_PUBLIC_API_URL` is compiled into the
frontend bundle, so changing the API origin needs the frontend image rebuilt with a matching
`--build-arg`, not just an env change.

## Run from source

Prerequisites: Docker, or Node 22+ with Rust stable and PostgreSQL 16 + pgvector for a local run.

```bash
# Docker dev stack (hot-reload frontend, rebuilt backend)
cp .env.example .env        # fill in secrets
docker compose up -d        # http://localhost:3000

# Local
cd apps/backend-rust && cargo run -p prysm-server   # :8000, provisions the schema on first boot
cd apps/frontend && npm install && npm run dev      # :3000
```

If a local Postgres already uses 5432, run the stack with `POSTGRES_HOST_PORT=55432 docker compose up`
(the same pattern works for `REDIS_HOST_PORT` and `API_HOST_PORT`; dev ports bind to loopback only).

## Environment

Copy `.env.example` to `.env`. The essentials:

| Variable | Purpose |
|---|---|
| `DATABASE_URL` | Postgres connection (plain or `postgresql+asyncpg://`, both accepted) |
| `SYSTEM_DATABASE_URL` | BYPASSRLS role used by background loops and schema provisioning |
| `JWT_SECRET_KEY` | access/refresh token signing |
| `ENCRYPTION_KEY` | 44-char base64 Fernet key for stored provider keys |
| `CORS_ORIGINS`, `APP_ORIGIN` | browser origins and canonical app URL |
| `REDIS_URL` | optional cache, rate limits and event fan-out |
| `BREVO_API_KEY` | transactional mail (SMTP ports are blocked in most clouds) |
| provider keys | set per user in Settings, or server-side for a hosted build |

## Commands

| Command | Where | Does |
|---|---|---|
| `docker compose up -d` | root | dev stack |
| `docker compose up -d --build backend` | root | rebuild the Rust backend (no hot reload) |
| `npm run build` / `npm run lint` | root | frontend build and lint (turbo) |
| `cd apps/frontend && npm test` | apps/frontend | Vitest suites |
| `cargo test` | apps/backend-rust | backend suites (DB tests skip without `DATABASE_URL`) |
| `cargo build --no-default-features -p prysm-server` | apps/backend-rust | open-core build |
| `npm run smoke:api` / `smoke:ui` | root | API and UI smoke checks |

More: `smoke:ui-mobile`, `smoke:ui-layout`, `smoke:timeline`, `smoke:timeline-drag`,
`smoke:timeline-touch`, `smoke:formatting`, `smoke:hydration`, `smoke:404`, `smoke:csp`.

## Architecture

```
apps/frontend        Next.js app router, components, hooks, Zustand store
apps/backend-rust    crates/core (server + community features)
                     crates/server (binary), optional proprietary crate behind a cargo feature
docker/              Dockerfiles and DB init scripts
scripts/             build, deploy, smoke and strip tooling
```

- The backend provisions and migrates its own schema on boot under an advisory lock; there is no
  external migration step.
- Requests run with row-level security: `app.user_id` is set per transaction, so every table is
  tenant-scoped even for the owner role.
- The frontend proxies `/api/*` to the backend through Next rewrites, so it is same-origin and
  avoids CORS.
- Design tokens, themes and component recipes: `apps/frontend/DESIGN.md`.
- Contributing notes, timeline invariants and test matrices: `apps/frontend` docs and the smoke
  scripts under `scripts/smoke/`.

## License

AGPL-3.0 for the open-core edition.
