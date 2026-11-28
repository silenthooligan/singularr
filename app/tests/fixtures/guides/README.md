# Guide catalog fixtures

`commit.json` is GitHub's answer for the commit the pinned copy of TRaSH Guides is at, recorded on
26 Nov 2026 and reduced:

    GET https://api.github.com/repos/TRaSH-Guides/Guides/commits/7316a2b6b9b81dd228512cfcd2a4de8698c7250a

The commit's id, its two dates and its tree's id are kept. The names and addresses of people, the
message, the parents, the changed files and every link are left out. The catalog reads the id and
the committer's date alone.

What the recording showed beside the body:

- The answer carried a weak `ETag`. Asked again with that value in `If-None-Match`, GitHub answered
  `304 Not Modified` with no body.
- A branch that does not exist answered `422 Unprocessable Entity`. GitHub documents `404` for a
  repository that does not exist. That answer was not recorded.
- An address without a token has 60 calls an hour (`X-RateLimit-Limit`). `X-RateLimit-Remaining`
  and `X-RateLimit-Reset` say how many are left and when the count starts again.

The listing of the commit and the files themselves are under `third_party/trash-guides`. Its
`SOURCE.txt` names the two addresses they came from. No test calls GitHub: each answers from these
files through the recorded transport.
