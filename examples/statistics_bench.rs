// Measure the same prepared query across builds. Check every row against
// exact integer sums, outside the timed section.
use mylite::Database;
use std::time::Instant;

fn main() {
    let n: usize = std::env::args().nth(1).unwrap_or_else(|| "2000".into()).parse().unwrap();
    assert!((1..=1_000_000).contains(&n));
    let mut db = Database::new();
    db.execute("CREATE TABLE readings(id INT PRIMARY KEY, n INT)", &[]).unwrap();
    for start in (0..n).step_by(500) {
        let values = (start..n.min(start+500)).map(|i| format!("({i},{})",i%97))
            .collect::<Vec<_>>().join(",");
        db.execute(&format!("INSERT INTO readings VALUES {values}"),&[]).unwrap();
    }
    let stmt = db.prepare("SELECT id, VAR_POP(n) OVER (ORDER BY id) AS running,
        STDDEV_SAMP(n) OVER (ORDER BY id ROWS 255 PRECEDING) AS moving FROM readings ORDER BY id").unwrap();
    let mut times = vec![];
    for iteration in 0..4 {
        let start = Instant::now();
        let result = db.execute_prepared(stmt,&[],true).unwrap();
        let elapsed = start.elapsed().as_micros();
        let rows = result["rows"].as_array().unwrap();
        assert_eq!(rows.len(),n);
        let (mut sum,mut sq,mut sliding,mut sliding_sq) = (0u64,0u64,0u64,0u64);
        for (i,row) in rows.iter().enumerate() {
            let x = (i%97) as u64;
            sum += x;
            sq += x*x;
            sliding += x;
            sliding_sq += x*x;
            if i>=256 {
                let old = ((i-256)%97) as u64;
                sliding -= old;
                sliding_sq -= old*old;
            }
            let k = (i+1) as u64;
            let m = k.min(256);
            let variance = (sq*k-sum*sum) as f64 / (k*k) as f64;
            assert_eq!(row[0],i);
            assert!((row[1].as_f64().unwrap()-variance).abs()<1e-8);
            if m==1 { assert!(row[2].is_null()); } else {
                let sample = (sliding_sq*m-sliding*sliding) as f64 / (m*(m-1)) as f64;
                assert!((row[2].as_f64().unwrap()-sample.sqrt()).abs()<1e-8);
            }
        }
        if iteration>0 { times.push(elapsed); }
    }
    times.sort_unstable();
    println!("{}",serde_json::json!({"rows":n,"median_us":times[1],"runs_us":times}));
}
