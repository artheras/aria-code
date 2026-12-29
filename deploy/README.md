# Deployment configuration

Run these commands from the repository root. All Docker `COPY` paths below use
the repository root as their build context.

| Purpose | Configuration | Command |
| --- | --- | --- |
| Local application, Ollama and optional bots | `deploy/compose.yaml` | `docker compose -f deploy/compose.yaml up --build` |
| Relay and Caddy | `deploy/compose.prod.yaml` | `docker compose -f deploy/compose.prod.yaml up --build -d` |
| Relay image | `deploy/Dockerfile.relay` | `docker build -f deploy/Dockerfile.relay -t aria-relay .` |
| Project-review image | `services/go/projectreview/Dockerfile` | `docker build -f services/go/projectreview/Dockerfile -t aria-review .` |
| Application image | Root `Dockerfile` | `docker build -t aria-code .` |
| Bot image | `services/aria-bots/Dockerfile` | `docker build -f services/aria-bots/Dockerfile -t aria-bots .` |

Compose build contexts resolve `..` from this directory to the repository root.
The Caddy bind mount resolves `./Caddyfile` within this directory. Configure its
domain and relay environment variables before deploying. A root `.env` may be
selected explicitly with `--env-file .env`; no credentials are committed here.

Both Compose files declare `name: aria-code`, preserving the default project and
named-volume prefix used by a checkout named `aria-code` before the move. For an
existing deployment with another project name, keep using its original `-p NAME`
or `COMPOSE_PROJECT_NAME`; do not create a new project to migrate configuration.
Services, ports, volume definitions and container commands are unchanged.

`cloudbuild.yaml` remains at the repository root because the existing production
trigger names that path. It builds `deploy/Dockerfile.relay`; image names, service
and region substitutions are unchanged. `deploy/cloudbuild.go.yaml` is the
explicitly selected no-traffic candidate configuration. Moving files does not
deploy an image or change an external trigger.

The identical former `Dockerfile.review` and `Dockerfile.review-go` are consolidated
into `services/go/projectreview/Dockerfile`. Update any external Dockerfile-path setting
to that canonical path before its next build. CI builds and health-checks the
canonical image once.
