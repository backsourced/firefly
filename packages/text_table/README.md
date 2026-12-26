# text_table

Tables for the terminal and for Markdown, with columns that line up.

```
firefly add text_table
```

```java
import text_table.{Table, Align}

Table t = Table(["name", "size"])
t.align(1, Align.Right)
t.row(["main.ffx", "1204"])
t.row(["lib.ffx", "98"])
print(t)             // lines between the columns
print(t.plain())     // only spaces
print(t.markdown())
```

```
name     │ size
─────────┼─────
main.ffx │ 1204
lib.ffx  │   98
```

`t.limit(20)` cuts longer cells. Characters that a terminal shows two columns wide, such as Chinese ones and most emoji,
count as one, so rows with them don't line up.

It reaches no files and no network. Licence: MIT or Apache 2.0, like Firefly.
