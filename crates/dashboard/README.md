# dashboard

## What it is

The program that shows the numbers. It reads files it is named, has [`stats`](../stats/README.md) count, and prints the numbers, writes them as a page, or serves that page on this machine alone. It changes nothing: it opens no store, asks no gateway, holds no credential and makes no operator action.

| File | What it does |
|---|---|
| `src/main.rs` | The command line, and the numbers as lines of JSON. **Start here** |
| `src/files.rs` | Reads an export, an evaluation set, runs and a journal, each whole or not at all, and has the numbers counted |
| `src/page.rs`, `src/style.css` | The numbers as one page of HTML: text and a few drawn bars, with everything escaped |
| `src/serve.rs` | Serves the page on the loopback address, under a token, to a `GET` and nothing else |

What it must get right:

- **It only shows.** No command and no request changes anything.
- **It listens on this machine alone,** and shows nothing without the token it made when it started. A request without it gets the same answer as one with a wrong path or a wrong name for the server.
- **Nothing from a file becomes a part of the page's markup,** and the page holds no script and loads nothing but its stylesheet.
- **A file is read whole or refused,** and nothing is waited for: not a pipe named in a file's place, and not one put there after the first look. A journal that other accounts can write to is refused.
- **What it shows is what `stats` counted,** with a bound rounded outwards once more where fewer digits are shown.

[Decision 0039](../../docs/decisions/0039-the-dashboard.md) gives the reasons and what it is built to keep out, and [contracts/numbers.md](../../contracts/numbers.md) the format of what `numbers` prints.

Limits: the token is in the address, so it is in the browser's history; it keeps other accounts from the server, not from the files, so keep the files and any page written from them private to your account; open the address as printed, since `localhost` may lead a browser to another account's listener; the page does not renew itself; whoever can write the files decides what the page says, and can make every page slow; one page is counted at a time; the bounds on requests slow an attack on the server down and do not end it.

## What it may import

`stats`, `evaluation` and `core`, and `httparse`, the HTTP reader the gateway already uses. Only this package reads files, listens or prints: `stats` does none of it.

## Which invariants it owns

- **24.** The dashboard only shows: it reads the files it is named and changes none, listens on this machine's loopback address alone, answers only a `GET` with its token and its own address, tells the browser to run nothing, and puts nothing from a file into its page as markup.

It is in [docs/invariants.md](../../docs/invariants.md), and what it does not say is in [docs/invariants-reference.md](../../docs/invariants-reference.md).

## How to test it

```
cargo test -p platform-dashboard
```

The tests are beside the code in each file, 22 of them, in less than a second: requests read and refused, the page escaped and holding nothing to run, and the command line.

The program is attacked from outside by `inv_24_the_dashboard_only_shows.rs` in [tests/invariants/](../../tests/invariants/README.md), which starts it and sends it bytes. `./check` runs both sets.

To use the program, which is built as `target/debug/dashboard`:

```
dashboard numbers FILES        the numbers, as lines of JSON
dashboard page FILES           the numbers, as one page of HTML
dashboard serve PORT FILES     that page, on this machine alone; PORT 0 takes any free port
```

`FILES` names what to count from, each at most once and at least one of the first two:

```
--export EXPORT                             as `gateway export-record` writes it
--evaluation SET RUNS CURRENT CANDIDATE     the runs of two agent versions on SET's development tasks
--journal JOURNAL                           with --evaluation: the journal of SET's guard set
```

`serve` prints one line, `{"serving":"http://127.0.0.1:PORT/TOKEN/"}`, and serves until it is stopped. Every command ends with 0, or with 1 and the reason on standard error.
