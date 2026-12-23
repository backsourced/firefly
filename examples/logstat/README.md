# logstat

A command-line tool that answers questions about the log files of web servers (nginx, Apache, Caddy):

```
firefly build -o logstat
./logstat summary access.log access.log.*.gz
./logstat top access.log --by address --since 24h
./logstat errors access.log --format json
cat access.log | ./logstat top --by hour
```

It shows how to make a tool with commands and options (`ArgParser`), read large files line by line,
work on several files at the same time (`parallel_map`), and write text, JSON or CSV.
`firefly test` runs its tests.
