# session-runner: reference

What does not fit on the one page of [README.md](README.md): what `run` needs, every file, what the runner must get right, what it does not do, and what its own tests cover.

## What `run` needs

`IMAGE` must be a plain name: letters, digits and a few marks, beginning with a letter or a digit, and 256 bytes at most, which is what the record takes for it. **The gateway must have a model door** (`--model-door` and `--model-provider`): both exits of a sandbox lead to the gateway, and the runner seals no session for a gateway that has nowhere to send its model calls. `FILE`, if given, must not be there yet: the runner makes it, readable by this account only, before it makes anything else.

## The files

| File | What it does |
|---|---|
| `src/main.rs` | Reads the command line |
| `src/sealed_session.rs` | The eight steps of one sealed session |
| `src/take_down.rs` | The one list of what is removed when a session is over |
| `src/stand_by.rs` | A second process that takes the session down if the runner is stopped from outside, if the runner's own take-down left something, or if the session's time and a minute more have passed |
| `src/operator_door.rs` | The runner's side of the operator door: where the agent door and the model door are, a new session, a session ended, events handed in |
| `src/record.rs` | The runner's part in the record: the events of three sources, counted and handed to the gateway |
| `src/program_output.rs` | COMMAND's standard output: passed on, and looked through for reports |
| `src/sandbox_log.rs` | The sandbox runtime's log of the sandbox, read into events |
| `src/sandbox_runtime.rs` | Every use of the sandbox runtime's program, `openshell` |
| `src/sandbox_policy.rs` | The reviewed policy texts from [`sandbox/`](../../sandbox/README.md), built into the program, and their comparison |

## What it must get right

What it must get right:

- **The session's token is held in memory and handed to the sandbox runtime through the environment of two commands,** one for each exit. It is never on a command line, in a file or in anything the runner prints. No sandbox holds it: the sandbox runtime attaches it at the sandbox's edge, as a bearer on the way to the agent door and as `x-api-key` on the way to the model door.
- **The sandbox is pointed at the gateway's own two doors.** Both addresses are asked for at the operator door, which only the gateway's account can stand behind, and are taken from nowhere else. An address that is not this machine's 127.0.0.1, or that names no port, is refused, and so is one address for both doors. The runner asks for both again just before the command is run, and once a second while it runs.
- **No sandbox is given a way to the model's provider, or a model key.** Its model exit leads to the gateway's model door, where a model call arrives under the session's name and is held against the session's policy ([contracts/model-provider.md](../../contracts/model-provider.md)).
- **Nothing runs under a policy that was not reviewed.** Before the command starts, the runner reads back what the sandbox runtime says it will enforce and compares it, line for line, with the text in `sandbox/effective-policy.yaml`. Space at the very end does not count. It looks again when the command is over, whether it ended or was cut short, and a policy that changed in between is the first thing it reports. The sandbox's main process, a `sleep` from the image the operator named, is already running at the first look; the command is not.
- **Nothing runs on a release of the sandbox runtime whose boundary was not probed.**
- **Whatever was made is taken down,** however the session ends: the command ending, the session's time running out, the gateway going away, a step failing, or the runner being stopped by Ctrl-C or a kill. Deleting a sandbox is the only thing that ends what runs in it, so the last case needs the stand-by.
- **A command that is cut short is still running, so the runner hurries.** It asks for the policy once and puts its three questions about the log once, gives the sandbox runtime five seconds for each answer, and deletes the sandbox.
- **What it hands in for the record decides nothing.** An event the gateway does not take is said on the runner's error output and is then missing from the record, where each source's own count shows the gap. While the command runs, the runner hands in reports about once a second and waits for the gateway's answer each time, as it does when it asks whether the gateway is still there: a gateway that takes a command and does not answer holds the runner for up to thirty seconds. The rest of what COMMAND printed, and everything from the sandbox runtime's log, is handed in when the sandbox is down, so that a program that goes on printing never keeps a sandbox up. Once the gateway is found gone, nothing more is sent to it.
- **What COMMAND prints is a claim, and stays one.** The runner says "the program's" of every report it hands in and of nothing else. It keeps at most 4,096 bytes of a line and at most 2,000 reports, and counts the rest.
- **No event is made of a line of the log that a program may have written.** A program in a sandbox can make one record of the sandbox runtime's log several lines, and write the later lines as it likes ([docs/facts.md](../../docs/facts.md)). The sandbox runtime counts records, not lines, so the runner asks it three questions: for the log; for one record fewer than the first answer had lines; and for the log once more. A log of sixty lines is asked for its newest fifty-nine records. If every record is one line, the answer is the sixty lines without the first. If one record is three lines, the log has only fifty-eight records, and the answer is all sixty lines. It asks at the lowest level, `trace`: the runtime counts first and then leaves out what is below the level asked for, and a record that is counted and not printed would hide a record of two lines.
  - **The log stood still:** the third answer is the first. Every line is then a record only if the second answer is the first without its first line. If so, events are made of the whole log.
  - **The log only grew:** the third answer is the first and more lines after it. The lines of the second answer are then one record each if there are exactly as many of them as records were asked for. If so, events are made of those lines, the log's newest, and of none before them, and the log is closed in the record as `in_part`.
  - **Anything else shows nothing.** The runner makes no events of the log and closes it as `not_believed`: it could not show that any line is the runtime's own. A question the sandbox runtime does not answer is among these.
  - A log of one line or none is believed after the first question: there is no record fewer to ask for.

  The reasoning, and what it takes for granted of the sandbox runtime, is written out at `what_is_shown` in `src/sandbox_runtime.rs`. When the command ran to its end, the first question is asked until two answers half a second apart are the same, and the three questions are put a second time if the first time did not show every line to be a record.
- **A take-down that fails is tried again.** The runner tries a second time after two seconds. If something is still left, it says what, ends with 125, and leaves the session to the stand-by, which tries six times, with twenty seconds between one try and the next, and then says what it could not remove.
- **The stand-by never takes a session down once only.** It looks again twenty seconds later: a runner that was stopped while the sandbox runtime was still making its sandbox can leave a sandbox that appears only afterwards.

## What it does not do

What it does not do:

- **It does not cap a session's model calls.** The gateway does, at its model door, from the session's policy (invariant 20). The runner only sees to it that a sandbox's model exit leads there and nowhere else.
- **It trusts the account it runs under.** It runs the `openshell` that this account's `PATH` leads to, and uses the socket it is given as the operator door without asking whose it is. A secret it has let go of is freed, not wiped from memory.
- **It does not watch its stand-by.** A stand-by that is killed alone is not replaced, and a runner that is then stopped from outside takes nothing down.
- **It does not survive both of its processes being killed together, or the machine going down.** Nothing is then taken down. The session ends at the gateway when its time is up, and its token is worth nothing from then on. The sandbox stays, with what runs in it and with both exits open, and so do the token, which is stored twice, the two profiles and the folder, until someone removes them. With the first twelve characters of the session's name for `ID`:

  ```
  openshell sandbox delete ps-ID
  gateway end-session --operator-door SOCKET --session NAME
  openshell provider delete ps-ID
  openshell provider delete pm-ID
  openshell profile delete platform-session-ID
  openshell profile delete platform-model-ID
  rm -r /tmp/platform-session-ID
  ```

  `openshell sandbox list` shows the sandboxes that are there. The sandbox goes first: the sandbox runtime refuses to delete a provider that a sandbox still uses. After the machine has been down, a sandbox can stay listed as `Deleting`: `podman ps -a` then shows its container as exited, and `podman rm` of that container lets the sandbox runtime finish. That was seen once ([docs/facts.md](../../docs/facts.md)).
- **It cannot end a session at a gateway that is gone.** It says so, and names the command that ends the session once the gateway answers. The sandbox and the stored token are removed either way, and the stand-by ends the session if the gateway is back while it is still trying.
- **A session that the gateway made just as the runner was killed, before the stand-by was started, is not ended.** Its token died with the runner and reached nobody. The session ends when its time is up.
- **The log of a sandbox can be short of its last lines.** The sandbox runtime's log runs up to about half a second behind what happens. The runner reads it until it reads the same twice, half a second apart, and reads at most its last 20,000 records. Of a session that was cut short it reads the log as it was at one moment, while the command is still running: what the command does between then and the sandbox's end is not in it. The record says `in_part` of such a log. **It can be short of its first lines as well:** of a log that grew while the runner asked about it, only the newest lines are shown to be the runtime's own. The record says `in_part` of that too, and the runner says on its error output how many lines it made events of. A log of more than 20,000 records that is still growing is not believed at all: what the runner is given of it no longer begins where it did.
- **A runner that is stopped from outside hands in nothing more.** The stand-by takes the session down and says nothing to the record: how the command ended, how much the two sources held and that the session was taken down are then not in it. A run rebuilt from the record gives the command's end as not known, and names as missing each source that was not closed and that nothing says the session was taken down.
- **It waits on the gateway when it hands in an event,** as it does when it asks whether the gateway is still there: up to thirty seconds if the gateway takes a command and does not answer.
- **A program can keep the record from holding what its sandbox's edge saw,** by writing into the log as above. It cannot do that unseen: the record then says the log was not believed. By keeping the log growing while the runner asks, it can keep the log's oldest lines out of the record, which then says `in_part`.

## Its own tests

34 tests. None of them starts a sandbox: they test the reading of the command line, an image's name that is longer than the record takes, the names a session's parts are given, the policy texts of the two exits and their comparison, the reading of what the sandbox runtime prints, the refusal of a door of the gateway's that is not on this machine's own address or names no port, and of one address for both doors, the reading of the sandbox runtime's log into events, that every event made of a line of that log is one the record's format takes, what three answers about a log show (a log that stood still, one that only grew, one that lost a record, a record of several lines wherever it stands, and answers that do not fit together), the reading of a command's output for reports, and an output whose reading broke off. **What the runner makes of a log that changed while it was asked about has these tests only:** no test can make the sandbox runtime's log change at the right moment.
