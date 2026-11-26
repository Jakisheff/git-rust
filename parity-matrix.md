# Parity matrix: mgit vs git

run `full5`: 1000 scenarios, 5 divergences. Cells: `ok` parity holds, `X` divergence, `.` not covered.

| template | branches | detached | gcreflog | linear | packed | rebase | remote | unborn |
|---|---|---|---|---|---|---|---|---|
| add | ok | ok | ok | ok | . | ok | ok | ok |
| branch | . | . | . | ok | . | . | . | ok |
| cat-file | ok | . | . | ok | ok | . | . | . |
| checkout | ok | ok | . | ok | ok | ok | ok | ok |
| checkout-b | ok | . | . | . | . | ok | ok | ok |
| checkout-ours | ok | . | . | . | . | ok | . | . |
| clone | . | . | . | . | ok | . | ok | . |
| clone-bare | . | . | . | . | . | . | ok | . |
| commit | ok | ok | ok | ok | . | ok | ok | ok |
| end | . | . | . | . | X | . | . | . |
| fetch | . | . | . | . | . | . | ok | . |
| gc | . | . | ok | ok | . | . | . | . |
| init | ok | ok | ok | ok | . | ok | ok | ok |
| log | ok | ok | ok | ok | ok | ok | ok | ok |
| ls-files | . | . | . | ok | ok | . | . | ok |
| ls-tree | ok | . | . | ok | ok | . | . | . |
| merge | ok | . | . | ok | . | ok | ok | . |
| mv | . | . | . | ok | . | . | . | . |
| pull | . | . | . | . | . | . | ok | . |
| push | . | . | . | . | . | . | ok | . |
| rebase | . | . | . | . | . | ok | . | . |
| rebase-continue | . | . | . | . | . | ok | . | . |
| reflog-expire | . | . | ok | ok | . | . | . | . |
| remote-add | . | . | . | . | . | . | ok | . |
| remote-v | . | . | . | . | . | . | ok | . |
| replay | . | . | . | . | X | . | . | . |
| reset | . | . | ok | ok | . | ok | . | ok |
| revert | . | . | ok | ok | . | . | . | . |
| rm | . | . | . | ok | . | . | . | . |
| status | ok | ok | ok | ok | ok | . | . | ok |
| tag | ok | ok | ok | ok | . | . | . | ok |
