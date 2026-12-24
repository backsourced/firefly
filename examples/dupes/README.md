# dupes

Finds files that exist more than once, and says how much space the copies take. It changes nothing on your disk.

```
firefly build -o dupes
./dupes ~/Pictures ~/Downloads
./dupes . --min-size 1000000 --count 5
./dupes ~/Music --json
```

```
4.8 MB wasted, 3 times 2.4 MB
    /home/ada/Downloads/beach (1).jpg
    /home/ada/Pictures/2025/beach.jpg
    /home/ada/Pictures/best/beach.jpg
12 files, 1 group of copies, 4.8 MB wasted, 7 ms
```

It shows how to make a tool with options (`ArgParser`), read many files at the same time (`parallel_map`), and
read large files piece by piece. Most files are never read to the end: a different size or a different start
already rules them out. Links are skipped, and two hard links to one file count as copies. `firefly test` runs its tests.
