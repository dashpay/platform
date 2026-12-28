# Data of real Tenderdash nodes

Each file is the `data` directory of a node, as JSON with the content of its files in hex. They come
from two local networks of four validators, with Tenderdash's end-to-end test application and keys
that were made for them. One validator was killed after a few blocks, so that some heights took
more than one round, and the others were killed at a random moment.

| File | Program | Consensus version | Node |
| --- | --- | --- | --- |
| `tenderdash2.json.gz` | Tenderdash 2.0.0 | 2 | one that went on |
| `tenderdash2-behind.json.gz` | Tenderdash 2.0.0 | 2 | the one that was killed first |
| `tenderdash3.json.gz` | Tenderdash 3.0.0-dev.1 | 3 | one that went on |

`goleveldb.json.gz` is a database that the version of goleveldb in Tenderdash wrote, with buffers and
tables of a few kilobytes: random puts and deletes, closed and opened now and then, and copied while
it was open. It has tables on two levels, a list of files with changes, and a journal.
`goleveldb-content.json.gz` has its keys and values in hex.
