// Run each size in a fresh process so Linux VmHWM covers only one fixture.
use mylite::Database;
use std::time::Instant;

fn peak_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|s| s.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

fn main() {
    let n = std::env::args().nth(1).map_or(50_000, |s| s.parse::<usize>().unwrap());
    assert!((1..=1_000_000).contains(&n));
    let mut db = Database::new();
    db.execute("CREATE TABLE samples(id INT PRIMARY KEY, n INT)", &[]).unwrap();
    for start in (0..n).step_by(500) {
        let values = (start..n.min(start + 500))
            .map(|i| format!("({i},{})", i % 97))
            .collect::<Vec<_>>()
            .join(",");
        db.execute(&format!("INSERT INTO samples VALUES {values}"), &[]).unwrap();
    }
    let statement = db.prepare("SELECT id, SUM(n) OVER(ORDER BY id) AS running,
        COUNT(*) OVER(ORDER BY id) AS seen FROM samples ORDER BY id").unwrap();
    let seeded_peak = peak_kib();
    let mut times = vec![];
    for round in 0..6 {
        let start = Instant::now();
        let output = db.execute_prepared(statement, &[], true).unwrap();
        let elapsed = start.elapsed().as_micros();
        let rows = output["rows"].as_array().unwrap();
        assert_eq!(rows.len(), n);
        let mut sum = 0;
        for (i, row) in rows.iter().enumerate() {
            sum += i % 97;
            assert_eq!(row[0], i);
            assert_eq!(row[1], sum.to_string());
            assert_eq!(row[2], i + 1);
        }
        if round > 0 {
            times.push(elapsed);
        }
    }
    times.sort_unstable();
    println!("{}", serde_json::json!({
        "rows":n, "median_us":times[2], "runs_us":times,
        "seeded_peak_kib":seeded_peak,"peak_kib":peak_kib()
    }));
}
