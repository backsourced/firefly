# Examples

Install Firefly ([how](../README.md#install)), clone the repository, and go into a folder:

```
git clone https://github.com/backsourced/firefly
cd firefly/examples/uptime
firefly dev
```

## Whole programs, with tests

| | | Start it with |
|---|---|---|
| [uptime](uptime) | watches websites and shows a live status page | `firefly dev` |
| [links](links) | makes short addresses, with accounts and a JSON API | `firefly run` |
| [chat](chat) | a chat room over WebSockets | `firefly dev` |
| [fullstack-todo](fullstack-todo) | a to-do list: server, SQLite and page | `firefly dev` |
| [website](website) | pages rendered on the server, and a form | `firefly dev` |
| [dupes](dupes) | finds files with the same content | `firefly run src/main.ffx ~/Downloads` |
| [logstat](logstat) | answers questions about the logs of web servers | `firefly run src/main.ffx summary access.log` |

## Programs with windows

[notes-app](notes-app), [dashboard.ffx](dashboard.ffx), [gui_form.ffx](gui_form.ffx), [gui_plot.ffx](gui_plot.ffx) and
[platformer](platformer), a small game. `firefly run dashboard.ffx` opens a window.

## Short ones

[hello.ffx](hello.ffx), [calculator.ffx](calculator.ffx), [bank.ffx](bank.ffx), [shapes.ffx](shapes.ffx),
[wordcount.ffx](wordcount.ffx) and [pipeline.ffx](pipeline.ffx) each show one part of the language.
