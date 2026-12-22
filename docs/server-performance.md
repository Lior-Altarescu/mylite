# Local server benchmark

## Phase 90 local measurements

Linux x64, Node 24.22.3, mysql2 3.27.0 and Rust 1.100.1. Each value is the median of three runs of `npm run bench:server`. The TCP and Unix columns show checked prepared primary-key reads per second. The pool uses four TCP clients. Each run measured five launches and five timed batches per transport after warmup. Server RSS excludes Node. Host load and hardware affect these figures. No Oracle MySQL reference process ran in this measurement.

| Profile | Server ready | Pair ready | Server RSS | TCP | TCP pool | Unix |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 8.4 | 7.12 ms | 8.60 ms | 8.8 MiB | 6,924 | 13,334 | 7,644 |
| 9.7 | 7.09 ms | 6.56 ms | 9.0 MiB | 10,243 | 13,340 | 6,739 |
| 26.7 | 6.16 ms | 6.87 ms | 8.9 MiB | 9,950 | 15,111 | 7,562 |
| 26.10 | 6.84 ms | 6.45 ms | 8.8 MiB | 7,077 | 16,509 | 6,206 |

[Raw phase 90 measurements](server-performance-90.json)

## Local rc.8 server measurements

Prepared primary-key reads per second on Linux x64 using mysql2. The pool column measures four concurrent TCP clients. The other throughput columns use one client each. Compare the Unix columns for the same transport.

| Profile | Server ready | Pair ready | Server RSS | TCP | TCP pool | Unix | MySQL Unix | MySQL RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 8.4 | 9.08 ms | 20.66 ms | 7.5 MiB | 2,299 | 7,764 | 5,838 | 10,352 | 491.2 MiB |
| 9.7 | 8.86 ms | 22.72 ms | 9.4 MiB | 2,355 | 7,028 | 5,257 | 9,384 | 495.7 MiB |
| 26.7 | 9.30 ms | 19.85 ms | 9.2 MiB | 2,300 | 8,187 | 6,314 | 12,169 | 497.6 MiB |
| 26.10 | 8.45 ms | 21.26 ms | 9.4 MiB | 2,571 | 7,942 | 6,302 | 11,619 | 495.3 MiB |

Readiness includes launch, connection and a successful query on every node. RSS covers the server process after the workload. MySQL used the standalone test configuration with a 48 MiB InnoDB buffer pool and other tests had already run on it. The sample measures test environments with different storage and durability behavior.

Run `npm run bench:server` from the checkout with mysql2 installed. To reproduce the reference comparison, insert `node server-bench.mjs "$scratch"` in standalone.sh after the server comparisons and before cleanup. Use only disposable sockets. The benchmark creates and removes its own test schema on the reference servers.

The client used Node 26.3.1 and mysql2 3.27.0. Each run started five servers and five two-node clusters per version. For each transport a single client populated 1,000 rows, warmed up with 300 prepared reads and timed five batches of 300 sequential reads. The pool used four concurrent workers with 75 reads each per batch on the same TCP server after the single-client test. Server RSS was sampled before the pool started. Each read checked the returned value. The summary uses the median of three run medians. Process RSS excludes the Node client. The MySQL instances ran multiple earlier tests, while the MyLiteDB instances were fresh. These figures are machine-specific and include client and transport overhead.

## Individual runs

```json
[
  [
    {
      "version": "8.4",
      "tcpReadsPerSecond": 2299,
      "serverMiB": 7.5,
      "poolReadsPerSecond": 7557,
      "serverMs": 9.08,
      "pairMs": 20.66,
      "unixReadsPerSecond": 5875,
      "mysqlSocketReadsPerSecond": 10352,
      "mysqlMiB": 490.7
    },
    {
      "version": "9.7",
      "tcpReadsPerSecond": 2355,
      "serverMiB": 9.4,
      "poolReadsPerSecond": 7133,
      "serverMs": 8.62,
      "pairMs": 19.86,
      "unixReadsPerSecond": 5257,
      "mysqlSocketReadsPerSecond": 9384,
      "mysqlMiB": 495.4
    },
    {
      "version": "26.7",
      "tcpReadsPerSecond": 1877,
      "serverMiB": 9.5,
      "poolReadsPerSecond": 7561,
      "serverMs": 9.3,
      "pairMs": 19.85,
      "unixReadsPerSecond": 5774,
      "mysqlSocketReadsPerSecond": 12353,
      "mysqlMiB": 497.3
    },
    {
      "version": "26.10",
      "tcpReadsPerSecond": 2480,
      "serverMiB": 9.4,
      "poolReadsPerSecond": 7942,
      "serverMs": 8.13,
      "pairMs": 21.26,
      "unixReadsPerSecond": 6302,
      "mysqlSocketReadsPerSecond": 11619,
      "mysqlMiB": 494.8
    }
  ],
  [
    {
      "version": "8.4",
      "tcpReadsPerSecond": 2591,
      "serverMiB": 7.5,
      "poolReadsPerSecond": 7972,
      "serverMs": 9.14,
      "pairMs": 22.55,
      "unixReadsPerSecond": 5838,
      "mysqlSocketReadsPerSecond": 11201,
      "mysqlMiB": 491.2
    },
    {
      "version": "9.7",
      "tcpReadsPerSecond": 2327,
      "serverMiB": 7.4,
      "poolReadsPerSecond": 6969,
      "serverMs": 8.86,
      "pairMs": 22.89,
      "unixReadsPerSecond": 5136,
      "mysqlSocketReadsPerSecond": 8613,
      "mysqlMiB": 495.7
    },
    {
      "version": "26.7",
      "tcpReadsPerSecond": 2792,
      "serverMiB": 9.2,
      "poolReadsPerSecond": 8187,
      "serverMs": 10.62,
      "pairMs": 19.65,
      "unixReadsPerSecond": 6314,
      "mysqlSocketReadsPerSecond": 12169,
      "mysqlMiB": 497.6
    },
    {
      "version": "26.10",
      "tcpReadsPerSecond": 2571,
      "serverMiB": 9.5,
      "poolReadsPerSecond": 7827,
      "serverMs": 8.45,
      "pairMs": 21.92,
      "unixReadsPerSecond": 6168,
      "mysqlSocketReadsPerSecond": 11577,
      "mysqlMiB": 495.3
    }
  ],
  [
    {
      "version": "8.4",
      "tcpReadsPerSecond": 2020,
      "serverMiB": 7.4,
      "poolReadsPerSecond": 7764,
      "serverMs": 8.55,
      "pairMs": 18.89,
      "unixReadsPerSecond": 5530,
      "mysqlSocketReadsPerSecond": 9886,
      "mysqlMiB": 491.9
    },
    {
      "version": "9.7",
      "tcpReadsPerSecond": 2668,
      "serverMiB": 9.5,
      "poolReadsPerSecond": 7028,
      "serverMs": 11.62,
      "pairMs": 22.72,
      "unixReadsPerSecond": 6132,
      "mysqlSocketReadsPerSecond": 11201,
      "mysqlMiB": 496.4
    },
    {
      "version": "26.7",
      "tcpReadsPerSecond": 2300,
      "serverMiB": 7.2,
      "poolReadsPerSecond": 8316,
      "serverMs": 8.54,
      "pairMs": 21.12,
      "unixReadsPerSecond": 6414,
      "mysqlSocketReadsPerSecond": 12133,
      "mysqlMiB": 498.3
    },
    {
      "version": "26.10",
      "tcpReadsPerSecond": 2711,
      "serverMiB": 7.2,
      "poolReadsPerSecond": 8740,
      "serverMs": 8.7,
      "pairMs": 19.93,
      "unixReadsPerSecond": 6713,
      "mysqlSocketReadsPerSecond": 11734,
      "mysqlMiB": 495.3
    }
  ]
]
```
