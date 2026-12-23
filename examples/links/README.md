# Links

A service that makes short addresses: accounts, web pages, a JSON API, and a database (SQLite,
PostgreSQL or MySQL). [A web service from start to server](../../docs/web-service.md) explains how it
is made and how it gets on a server.

```
firefly run                # http://localhost:8080, data in links.db
firefly test
firefly build -o links     # one file that runs on its own
```

| Setting | Meaning |
| --- | --- |
| `DATABASE_URL` | `links.db`, `postgres://user:password@host/name` or `mysql://...` |
| `SESSION_SECRET` | any long random text; without it, everybody is logged out at each start |
| `PORT` | 8080 |
| `BEHIND_PROXY` | `1` when nginx, Caddy or a cloud service stands in front |

`Dockerfile`, `links.service` (systemd) and `Caddyfile` show three ways to put it on a server.
