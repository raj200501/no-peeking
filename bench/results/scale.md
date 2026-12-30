| layout | commits | objects in the store | not reachable from HEAD | blobs compared | store | tracked files | seal | audit, median (min to max) | git rev-list --objects HEAD alone | peak memory | findings (definitive) |
|---|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| packed, base commit near the tip | 200 | 1010 | 25 | 5 (0.0 MiB) | 0.2 MiB | 27 | - | 0.05 s (0.05 to 0.05) | 0.00 s | 5 MiB | 2 (1) |
| packed, base commit near the root | 200 | 1010 | 945 | 189 (0.1 MiB) | 0.2 MiB | 17 | - | 0.05 s (0.05 to 0.05) | 0.00 s | 5 MiB | 2 (1) |
| sealed copy of the row above (strict audit) | 1 | 22 | 0 | 0 (0.0 MiB) | 0.0 MiB | 17 | 0.09 s | 0.04 s (0.04 to 0.04) | 0.00 s | 4 MiB | 0 (0) |
| loose objects, base commit near the root | 200 | 1010 | 945 | 189 (0.1 MiB) | 3.9 MiB | 17 | - | 0.09 s (0.08 to 0.09) | 0.00 s | 5 MiB | 2 (1) |
| packed, base commit near the tip | 2000 | 10010 | 25 | 5 (0.0 MiB) | 1.6 MiB | 207 | - | 0.11 s (0.11 to 0.12) | 0.03 s | 5 MiB | 2 (1) |
| packed, base commit near the root | 2000 | 10010 | 9495 | 1899 (1.1 MiB) | 1.6 MiB | 107 | - | 0.14 s (0.13 to 0.14) | 0.00 s | 7 MiB | 2 (1) |
| sealed copy of the row above (strict audit) | 1 | 112 | 0 | 0 (0.0 MiB) | 0.0 MiB | 107 | 0.16 s | 0.04 s (0.04 to 0.04) | 0.00 s | 5 MiB | 0 (0) |
| loose objects, base commit near the root | 2000 | 10010 | 9495 | 1899 (1.1 MiB) | 45.9 MiB | 107 | - | 0.49 s (0.49 to 0.51) | 0.01 s | 7 MiB | 2 (1) |
| packed, base commit near the tip | 20000 | 100010 | 25 | 5 (0.0 MiB) | 31.8 MiB | 2007 | - | 2.02 s (2.01 to 2.05) | 1.61 s | 12 MiB | 2 (1) |
| packed, base commit near the root | 20000 | 100010 | 94995 | 18999 (11.3 MiB) | 31.3 MiB | 1007 | - | 2.23 s (2.17 to 2.34) | 0.03 s | 28 MiB | 2 (1) |
| sealed copy of the row above (strict audit) | 1 | 1012 | 0 | 0 (0.0 MiB) | 0.4 MiB | 1007 | 2.14 s | 0.05 s (0.05 to 0.05) | 0.00 s | 5 MiB | 0 (0) |

Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.60GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
