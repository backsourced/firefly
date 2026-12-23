# Databases

One class, `Db`, works with SQLite (built in: a file, or in memory), PostgreSQL, and MySQL or MariaDB.

```firefly
Db db = Db.open("app.db")            // a file, made if it is missing
Db db = Db.memory()                  // SQLite in memory
Db db = Db.open("postgres://app:secret@db.example.com/shop")
Db db = Db.open("mysql://app:secret@db.example.com/shop", 20)   // up to 20 connections
```

## Reading and writing

```firefly
data class User { int id; string name; int? age }

db.exec("INSERT INTO users (name, age) VALUES (?, ?)", ["Ada", 36])     // rows changed
for row in db.query("SELECT * FROM users WHERE age > ?", [30]) { print(row.get_string("name")) }
List<User> all = db.select("SELECT * FROM users")        // columns and fields go together by name
User? ada = db.select_one("SELECT * FROM users WHERE name = ?", ["Ada"])
```

Write `?` where a value goes (PostgreSQL's `$1` works too). Values never become part of the SQL text,
so they cannot break it. They can be numbers, texts, booleans, null, `Decimal`, `Date`, `DateTime`
and `Json`.

A `Row` has `get_int`, `get_float`, `get_string`, `get_bool`, `get_decimal`, `get_time`, `get_date`,
`is_null`, `get` (as `Json`) and `to_json`. For an exact NUMERIC or DECIMAL column use `get_decimal`.

`db.last_insert_id()` gives the id of the row this thread just inserted. PostgreSQL has no such
thing: write `INSERT ... RETURNING id` and read it with `query_one`.

## Transactions

```firefly
db.transaction(tx -> {
    tx.exec("UPDATE accounts SET amount = amount - ? WHERE id = ?", [50, 1])
    tx.exec("UPDATE accounts SET amount = amount + ? WHERE id = ?", [50, 2])
})
```

Everything is saved when the function returns, and nothing when it throws. Use `tx` inside: with a
server, `db` would take another connection. With a server, `db.begin()` is an error for that reason.

## Changing the tables of a running program

```firefly
db.migrate([
    "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
    "ALTER TABLE users ADD COLUMN age INT"
])
```

Each step runs once; the database remembers which ones it has seen. Add new steps at the end and
leave old ones as they are: a changed step is an error. MySQL saves table changes at once, so a step
that fails halfway is not undone there. Start one copy of the program first when several share a database.

## Errors

```firefly
try {
    db.exec("INSERT INTO users (email) VALUES (?)", [email])
} catch (DbError e) {
    if e.kind == "unique" { print("that address is taken") } else { throw e }
}
```

`kind` is the same for every database: `unique`, `foreign_key`, `not_null`, `check`, `retry` (another
transaction was in the way: run yours again), `login`, `connection`, `sql`, or empty. `code` is the
database's own code. SQLite checks foreign keys too.

## Connections

A `Db` of a server keeps a pool. Any number of threads and light tasks can use it; one that finds no
free connection waits up to 30 seconds. A connection the server has closed in the meantime is replaced.

| At the end of the address | Meaning |
|---|---|
| nothing, or `?sslmode=prefer` | encrypted if the server offers it |
| `?sslmode=require` | encrypted or an error; the certificate is not checked |
| `?sslmode=verify-full` | encrypted, and the certificate must be valid for that name |
| `?sslmode=disable` | not encrypted |

Over the internet, use `verify-full`: the first two do not notice someone who pretends to be the server.

## Not there

Results are read whole, not row by row. There is no LISTEN/NOTIFY and no COPY. MySQL times count as UTC.
A browser program can't open a database: let it ask your server.

Tested with SQLite, PostgreSQL 16, MySQL 8.0 and MariaDB 10.11.
