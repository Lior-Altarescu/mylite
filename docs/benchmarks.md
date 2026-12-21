# Fork and first-insert measurements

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
