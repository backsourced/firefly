# A web service from start to server

This guide makes a service that shortens web addresses: people sign up, add links and see how often each
was used. It has a database, a JSON API for other programs, and tests. At the end it runs on a server
with HTTPS. The finished project is in [examples/links](../examples/links).

You should have read [First steps](start.md).

## 1. A server that answers

```
firefly new links
cd links
```

Put this into `src/main.ffx` and start it with `firefly run`:

```firefly
// skip: runs until stopped
Server app = Server()
app.get("/", req -> Response.text("Hello from {req.path}"))
app.get("/hello/:name", req -> Response.json({"hello": req.param("name")}))
app.listen(8080)
```

`http://localhost:8080/hello/Ada` answers `{"hello":"Ada"}`. `:name` stands for any text in that place.
A handler gets a `Request` and gives a `Response`. Many handlers run at the same time, on several threads, so one may
simply wait for a database; data that they share needs a [lock](library.md#threads-and-channels). `firefly watch run` starts the program again when you save.

## 2. The data

Everything that talks to the database goes into one class, in `src/store.ffx`. Pages don't contain SQL, and the
class can be tested alone.

```firefly
data class Link { string code, string url, int clicks }

class Store {
    private Db db

    Store(string address) throws {
        db = Db.open(address)
        db.migrate([
            "CREATE TABLE links (code VARCHAR(40) PRIMARY KEY, url VARCHAR(2000) NOT NULL, clicks BIGINT NOT NULL)"
        ])
    }

    Link add(string code, string url) throws {
        if !url.starts_with("https://") && !url.starts_with("http://") { throw ValueError("write an address that starts with https://") }
        try {
            db.exec("INSERT INTO links (code, url, clicks) VALUES (?, ?, 0)", [code, url])
        } catch (DbError e) {
            if e.kind == "unique" { throw ValueError("'{code}' is taken") }
            throw e
        }
        return Link(code, url, 0)
    }

    List<Link> all() throws { return db.select("SELECT code, url, clicks FROM links ORDER BY code") }

    string? follow(string code) throws {
        Link? link = db.select_one("SELECT code, url, clicks FROM links WHERE code = ?", [code])
        if link == null { return null }
        db.exec("UPDATE links SET clicks = clicks + 1 WHERE code = ?", [code])
        return link.url
    }
}

Store store = Store(":memory:")          // a database that lives only as long as the program
store.add("docs", "https://example.com/docs")
print(store.follow("docs"), store.follow("nothing"))
print(store.all())
try { store.add("docs", "https://example.com") } catch (ValueError e) { print(e.message) }
// prints:
// https://example.com/docs null
// [Link { code: "docs", url: "https://example.com/docs", clicks: 1 }]
// 'docs' is taken
```

* The address decides which database it is: a file name is SQLite, `postgres://...` and `mysql://...` are
  servers. The rest of the program stays the same.
* `migrate` runs each step once and remembers which ones it has run. When the program needs another
  column next month, add a step at the end; never change an old one.
* Values go into the `?` places, never into the text of the query. That is what keeps out SQL injection.
* `select` fills the fields of your class by name.

More about it: [databases.md](databases.md).

## 3. Pages and forms

`src/site.ffx` holds one function that builds the server, `Server make_site(Store store, string secret)`. `main.ffx`
calls it, and so do the tests. Text goes into pages through `Html`, which turns `<` into `&lt;`, so nobody can put a
script into your page:

```firefly
Html row = Html.el("li").add(Html.el("a").attr("href", "/docs").text("Docs & <b>more</b>"))
print(row.render())
// prints:
// <li><a href="/docs">Docs &amp; &lt;b&gt;more&lt;/b&gt;</a></li>
```

A form that changes something needs protection against other sites that send it in a visitor's name. Two lines
turn that on, `app.use_sessions(secret)` and `app.use_csrf()`, and `csrf_field(req)` puts the matching
hidden field into the form. Without it the server answers 403.

After a form, answer with a redirect (`Response.redirect("/").with_status(303)`), so that reloading the page doesn't send
it again.

## 4. Accounts

```firefly
string stored = hash_password("correct horse")
print(verify_password("correct horse", stored), verify_password("wrong", stored))
// prints:
// true false
```

Only `stored` goes into the database. After a login, `req.session.set("user", name)` remembers who it is, in a cookie that
is signed with your secret and that scripts can't read. A function used by every page that needs an account:

```firefly
string signed_in(Request req) throws {
    string user = req.session.get("user")
    if user == "" { throw HttpError(401, "log in first") }
    return user
}
```

`throw HttpError(status, text)` works anywhere below a handler. Every other exception is logged with its place in
the code and answered with a plain 500, so no details get out.

## 5. An API for other programs

```firefly
data class NewLink { string url, string code = "" }

Response create(string body) throws {
    NewLink wanted = try from_json(body) ?? throw HttpError(400, "send \{\"url\": \"https://...\"}")
    return Response.json({"code": wanted.code, "url": wanted.url}).with_status(201)
}
print(create("\{\"url\": \"https://example.com\", \"code\": \"ex\"}").body)
try { create("nonsense") } catch (HttpError e) { print(e.status, e.message) }
// prints:
// {"code":"ex","url":"https://example.com"}
// 400 send {"url": "https://..."}
```

A field with a default value may be missing; any other missing field, or one of the wrong type, is an error.

## 6. Tests

A test starts the real site on a free port, with a database in memory. `keep_cookies()` makes the client behave like a
browser that stays logged in.

```firefly
// skip: part of the project
Store store = Store(":memory:")
int port = make_site(store, "a secret for the tests only").start(0)

test "a link leads to its address" {
    store.add("ada", "https://example.com/docs", "docs")
    HttpClient visitor = HttpClient("http://127.0.0.1:{port}").keep_cookies()
    visitor.redirects = 0
    assert_eq(visitor.get("/docs").header("location"), "https://example.com/docs")
}
```

`firefly test --coverage` shows which lines no test has reached.

## 7. Before it meets the world

| Line | What it does |
| --- | --- |
| `app.use_rate_limit(300, 60000)` | at most 300 requests a minute from one address |
| `app.max_body = 1000000` | larger uploads are refused before they arrive |
| `app.use_compression()` | texts are sent compressed |
| `app.log_requests(true)` | one line for each request |
| `app.behind_proxy()` | behind nginx, Caddy or a cloud service: `req.ip()` is the visitor, not the proxy |
| `app.get("/health", ...)` | something for the monitoring to look at |

Settings that differ between your computer and the server come from the environment: `env("DATABASE_URL")`. Secrets never
go into the code or into git. A good secret: `firefly run -e 'print(random_token())'` or `openssl rand -hex 32`.

`firefly audit` looks for known security holes in the packages you use.

## 8. On a server

```
firefly build -o links
```

This gives one file. It needs nothing but the system's C library: no Firefly, no runtime to install. Build on a
system that is not newer than the server, or make a file that runs on every Linux with
`firefly build --target linux-x64-static` (this needs zig; it also works from Windows and macOS).

**With systemd**, on your own machine or a rented one:

```
scp links links.service server:
ssh server
sudo install links /usr/local/bin/links
sudo install -m 600 /dev/stdin /etc/links.env <<< "SESSION_SECRET=$(openssl rand -hex 32)"
sudo install -m 644 links.service /etc/systemd/system/
sudo systemctl enable --now links
journalctl -u links -f          # what it prints
```

[links.service](../examples/links/links.service) runs it as a user of its own who can write only to
`/var/lib/links`, and starts it again if it should ever crash.

**HTTPS.** Put [Caddy](https://caddyserver.com) in front; it gets the certificate by itself. The whole
[Caddyfile](../examples/links/Caddyfile) is three lines. Then set `BEHIND_PROXY=1` in `/etc/links.env`. If you have certificate
files, Firefly can do without a proxy: `app.listen_tls(443, "cert.pem", "key.pem")`, with HTTP/2.

**With Docker**, the [Dockerfile](../examples/links/Dockerfile) builds the program in one image and puts only the finished file into
the second:

```
docker build -t links .
docker run -d -p 8080:8080 -v links:/data -e SESSION_SECRET=... links
```

**A new version.** Copy the new file and `sudo systemctl restart links`. When systemd, Docker or Kubernetes asks the program
to stop, it takes no new requests, finishes the open ones, and goes on after `app.listen(...)`, where you close the
database. To stop your own loops too, ask `stop_requested()`.

**More than one copy.** Sessions are in the cookie, so any copy can answer any request if all have the same secret
and use the same PostgreSQL or MySQL server. SQLite is for one machine; it is fast, and enough for more services than one
would think.

**Backups.** For SQLite: `sqlite3 /var/lib/links/links.db ".backup links-copy.db"` copies a database that is in use. For the
others use `pg_dump` or `mysqldump`.
