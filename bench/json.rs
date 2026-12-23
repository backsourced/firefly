fn main() {
    let mut r = vec![];
    for i in 0..200000 {
        r.push(format!(
            "{{\"id\":{},\"name\":\"user {}\",\"score\":{}.5,\"tags\":[\"a\",\"b\"],\"ok\":true}}",
            i, i, i
        ));
    }
    let s = format!("[{}]", r.join(","));
    let mut n = 0;
    for _ in 0..3 {
        let d: serde_json::Value = serde_json::from_str(&s).unwrap();
        n += d.as_array().unwrap().len();
        n += d.to_string().len();
    }
    println!("{}", n);
}
