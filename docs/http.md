# HTTP: server and client

## Large bodies, piece by piece

An ordinary handler gets the whole body in `req.body` (at most `app.max_body`, 16 MB) and returns the
whole answer. For anything larger, or anything that takes a while, use these. The faster side always
waits for the slower one, so memory use stays small.

```firefly
app.upload("/files/:id", req -> {                  // runs as soon as the request's head is there
    int size = req.save_to("files/" + clean(req.param("id")))
    return Response.text("{size} bytes")
})
app.upload("/import", req -> {
    int n = 0
    for part in req.chunks() { n += count_lines(part) }
    return Response.text("{n}")
}, "PUT")

app.get("/export", req -> Response.stream(out -> { // runs while the client reads
    for row in rows { out.write(row.to_csv()) }
}))
app.get("/video", req -> Response.file("video.mp4"))
```

`app.max_upload` limits the size of `upload` routes (0, the start value: no limit). `Response.file`
sends large files in pieces, answers requests for a part of a file (206) and says "you have it
already" (304).

If the function of `Response.stream` throws, the client sees that the answer broke off. If the client
goes away, `out.write` throws an IOError.

## Forms with files

```firefly
app.upload("/photos", req -> {
    for p in req.parts() {
        if p.filename == "" { print(p.name, "=", p.text()) }
        else { p.save_to("photos/{uuid()}.jpg") }      // never trust p.filename as a path
    }
    return Response.redirect("/")
})
```

`req.form()` gives the fields of any form as a map (for a file, its name).

## Events for the browser

```firefly
app.get("/news", req -> Response.events(out -> {
    while true { out.event(next_news()); sleep_ms(1000) }
}))
```

In the browser: `new EventSource("/news").onmessage = e => ...`. Every open connection is a light
task and takes no thread. Its handler ends when the client is gone and something is written.

## HTTP/2 and compression

Over HTTPS (`listen_tls`) the server speaks HTTP/2 with clients that can, which all browsers do.
Handlers don't change; `req.version` tells. Without HTTPS it accepts HTTP/2 from clients that start
with it, such as a proxy. `app.http2 = false` turns it off. WebSockets use HTTP/1.1.

`app.use_compression()` sends texts of 1 KB and more compressed.

## The client

```firefly
Response r = http_get("https://example.com/")          // also http_post, http_post_json, http_request

HttpClient api = HttpClient("https://api.example.com/v1")
api.bearer(env("API_KEY"))
api.retries = 3                                        // with growing waits; not for POST
User u = from_json(api.get("/users/7").check().json_body())
api.post("/users", {"name": "Ada"}).check()
api.download("/report.pdf", "report.pdf")
api.upload("/backup", "backup.tar")

using HttpStream s = api.stream("GET", "/log")
for line in s.lines() { print(line) }
```

`check()` throws an `HttpError` unless the status is 200 to 299. Without it you look at `status`
yourself. No connection, or no answer in time, is an `IOError`.

Connections are used again, compressed answers are unpacked, and redirects are followed (up to 10;
`redirects = 0` gives you the redirect). `Authorization` and cookies are not sent on to another
server. The proxies in `HTTPS_PROXY`, `http_proxy`, `ALL_PROXY` and `NO_PROXY` are used. Certificates
are checked against Mozilla's list, the system's and the file in `FIREFLY_CA_FILE`.

The client uses HTTP/1.1. It does not speak HTTP/2 or SOCKS.
