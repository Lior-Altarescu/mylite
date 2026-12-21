# Fork and first-insert measurements

## rc.4 compared with rc.3

Run `node bench-compare.mjs /path/to/rc3` from the checkout. It alternates order across three pairs and compares medians. An optional second argument sets the maximum allowed ratio for any measurement, defaulting to 1.5. This coarse check passed on Linux x86-64 with Node.js 26.3.1. For 100,000 rows the first insert took about 5% longer. Host load and warmup affect these microbenchmarks.

The final six lines give row count, operation, baseline µs, current µs and ratio.

```text
baseline 1 0 rows, median batch averages in µs: fork 0.854 first insert 34.376
1000 rows, median batch averages in µs: fork 0.710 first insert 33.719
100000 rows, median batch averages in µs: fork 0.522 first insert 28.957
current 1 0 rows, median batch averages in µs: fork 1.008 first insert 42.998
1000 rows, median batch averages in µs: fork 0.807 first insert 44.167
100000 rows, median batch averages in µs: fork 0.526 first insert 30.353
current 2 0 rows, median batch averages in µs: fork 0.950 first insert 36.803
1000 rows, median batch averages in µs: fork 0.587 first insert 34.589
100000 rows, median batch averages in µs: fork 0.532 first insert 31.830
baseline 2 0 rows, median batch averages in µs: fork 0.863 first insert 33.998
1000 rows, median batch averages in µs: fork 0.625 first insert 31.509
100000 rows, median batch averages in µs: fork 0.547 first insert 29.922
baseline 3 0 rows, median batch averages in µs: fork 0.823 first insert 31.201
1000 rows, median batch averages in µs: fork 0.653 first insert 30.979
100000 rows, median batch averages in µs: fork 0.521 first insert 28.350
current 3 0 rows, median batch averages in µs: fork 0.903 first insert 34.158
1000 rows, median batch averages in µs: fork 0.621 first insert 31.647
100000 rows, median batch averages in µs: fork 0.539 first insert 29.389
0 fork 0.854 0.95 1.11
0 insert 33.998 36.803 1.08
1000 fork 0.653 0.621 0.95
1000 insert 31.509 34.589 1.10
100000 fork 0.522 0.532 1.02
100000 insert 28.957 30.353 1.05
```

## Historical results

The first rc.3 run varied from the measurements published for rc.2. To control for host differences, the same Linux x86-64 machine ran the [benchmark](../bench.mjs) from the released rc.2 archive and the rc.3 checkout alternately, three times each, using Node.js 26.3.1. The README reports the middle value of the three rc.3 batch medians for each cell. The initial run is preserved separately below. These are wall-clock times on a shared host.

## Initial rc.3 run

```text
0 rows, median batch averages in µs: fork 2.305 first insert 103.523
1000 rows, median batch averages in µs: fork 1.424 first insert 103.964
100000 rows, median batch averages in µs: fork 1.186 first insert 61.003
```

## Paired runs of rc.2

```text
0 rows, median batch averages in µs: fork 1.655 first insert 73.633
1000 rows, median batch averages in µs: fork 1.281 first insert 67.552
100000 rows, median batch averages in µs: fork 1.061 first insert 63.431
0 rows, median batch averages in µs: fork 1.400 first insert 56.353
1000 rows, median batch averages in µs: fork 0.950 first insert 49.747
100000 rows, median batch averages in µs: fork 0.713 first insert 40.080
0 rows, median batch averages in µs: fork 1.640 first insert 77.883
1000 rows, median batch averages in µs: fork 1.678 first insert 83.623
100000 rows, median batch averages in µs: fork 0.768 first insert 40.801
```

## Paired runs of rc.3

```text
0 rows, median batch averages in µs: fork 1.282 first insert 50.340
1000 rows, median batch averages in µs: fork 0.808 first insert 42.079
100000 rows, median batch averages in µs: fork 0.816 first insert 46.521
0 rows, median batch averages in µs: fork 1.276 first insert 50.163
1000 rows, median batch averages in µs: fork 0.985 first insert 46.761
100000 rows, median batch averages in µs: fork 0.862 first insert 44.613
0 rows, median batch averages in µs: fork 1.152 first insert 50.113
1000 rows, median batch averages in µs: fork 0.837 first insert 48.263
100000 rows, median batch averages in µs: fork 0.835 first insert 50.201
```
