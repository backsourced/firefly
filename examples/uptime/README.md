# uptime

Watches your websites and shows a live status page. Every site is asked every 30 seconds, the answers are kept in
SQLite, and the page shows which sites are up, how fast they answered and how often they were down.

```
firefly dev                    # http://localhost:8080
firefly test
firefly build -o site          # the program and its page, ready to deploy
cp uptime.toml site/ && cd site && ./uptime
```

Put your own sites into [uptime.toml](uptime.toml). The page shows their names, addresses and results to everyone who can open it.

| Setting | Meaning |
| --- | --- |
| `UPTIME_CONFIG` | `uptime.toml` |
| `UPTIME_DB` | `uptime.db` |
| `PORT` | 8080 |

The same page also opens as a window on your desktop, while the server runs:

```
UPTIME_SERVER=http://localhost:8080 firefly run client/main.ffx
```

## How it works

* [shared/model.ffx](shared/model.ffx) holds the types that travel between server and page. Rename a field there, and
  `firefly check client/main.ffx` and `firefly check server/main.ffx` show every place that has to change.
* [server/monitor.ffx](server/monitor.ffx) asks all sites at the same time, each in a light task, and stores the answers.
* [client/main.ffx](client/main.ffx) is the page. It runs in the browser as WebAssembly.
