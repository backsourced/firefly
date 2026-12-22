```firefly home
data class Task { string title, bool done }

List<Task> tasks = [Task("write code", true), Task("ship it", false)]

for t in tasks {
    string mark = if t.done { "x" } else { " " }
    print("[{mark}] {t.title}")
}

float<km/hour> speed = 100 m / 9.58 s
print("a sprinter runs {speed.to(km/hour):.1} km/h")
```
