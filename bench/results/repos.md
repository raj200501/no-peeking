| project | license | fix (base..fix) | fix size | commits (after the base) | objects | naive workspace: definitive / strong / weak | by channel | audit | seal | sealed copy: objects, findings | bundle restores the fix |
|---|---|---|---|---:|---:|---|---|---:|---:|---|---|
| humanize | MIT | Fix `naturalsize()` rounding rollover at unit boundaries (#329) (7574e0cc37..823ad6096e) | 2 files, 15 added lines | 1135 (79) | 6039 | 4 / 2 / 2 | git=8 | 0.18 s | 0.25 s | 166, 0 | yes |
| pretty-bytes | MIT | Fix precision with the `binary` option (#88) (4186190a6d..c9fd9510ac) | 2 files, 16 added lines | 97 (16) | 464 | 4 / 2 / 4 | git=10 | 0.09 s | 0.16 s | 17, 0 | yes |
| toml | MIT | Require 2-digit hour (977512833f..59c762d210) | 2 files, 20 added lines | 542 (76) | 3893 | 4 / 2 / 2 | git=8 | 0.21 s | 0.24 s | 674, 0 | yes |
| schedule | MIT | Fix hour.at('MM:SS') parsing bug (#290) (b3e75d2813..1dab2d43ac) | 2 files, 15 added lines | 404 (66) | 1571 | 4 / 2 / 2 | git=8 | 0.15 s | 0.17 s | 35, 0 | yes |
| tomli | MIT | Fix exception type given invalid date or datetime (b0691ff9c9..8d34a60115) | 4 files, 14 added lines | 383 (227) | 3716 | 6 / 4 / 2 | git=12 | 0.20 s | 0.24 s | 702, 0 | yes |

Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.60GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
