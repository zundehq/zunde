# The operator door, version 1

The operator door is how the operator tells a running gateway what to do. It is a Unix socket on the host, at the path given with `--operator-door`. Only the account the gateway runs under can use it. The gateway's own commands, such as `gateway approve`, speak this format; so can any program the operator writes. The reasons are in [decision 0020](../docs/decisions/0020-the-operator-door.md).

**Nothing here can be reached from the agent door** (invariant 3).

## Where the door may be

The gateway does not start unless all of this holds for the path it is given:

- **The folder can be entered by its owner alone.** The message says how to make it so: `chmod 700`.
- **Nobody else could put another socket in its place.** The path is not a link. The folder and every folder above it belong to the gateway's account or to root, and none of them can be written to by anyone else. One exception: a folder further up may be open to all if it is sticky, as the temporary folder is.
- **No other gateway has its door there.** A lock file, the door's path with `.lock` added, is held for as long as the gateway runs.
- **What is at the path is nothing, or a socket that nobody is listening at,** which was left by a gateway that stopped and is replaced. A socket that another program is listening at is left alone, and so is anything that is not a socket. The gateway refuses to start on either.
- The path is at most 107 bytes long, which is Linux's limit for a socket.

The gateway then makes the socket usable by its owner alone.

## One command for each connection

Connect, send one line, **close the connection for sending**, read one line. The gateway then closes the connection.

- **The command** is one JSON object on one line, with or without a line feed after it. It names itself in `command` and carries that command's members and no others.
- **The gateway reads everything the sender sends before it does anything.** The sender says it has finished by closing its side of the connection for sending (`shutdown` for writing; a program that only writes and then waits has not finished). So nothing can follow a command and be dropped unread: a second line refuses the first.
- **It is read strictly.** Not strict JSON, a key twice, a member that is not part of the command, a missing member, a member of the wrong type, or anything after the line: the command is refused and nothing is done.
- **The answer** is one JSON object on one line, of any length. `{"ok":true}`, with the command's results beside it, means it was done. `{"ok":false,"error":"..."}` means it was not, and says why.

**Limits.**

| Limit | What happens beyond it |
|---|---|
| A command is at most 65,536 bytes, its line feed included | It is refused. Its sender may find the connection closed before it has read the answer |
| A command has five seconds to arrive whole, from the moment of connecting | It is refused: `the command did not arrive in time` |
| The door handles 16 connections at once | One more is not read. It is answered at once with `"ok":false` and an error that begins `the operator door is busy`. Nothing was done; send it again |

**A command that was answered `"ok":false` was not carried out.** There is one exception, and its error says so in words: `end_session` when the approval queue cannot be used after a fault in the gateway. The session is ended, and its requests for approval could not be removed. A command whose answer never came may or may not have been carried out: look, with `approvals` or `show-unresolved`, before sending it again.

## The commands

| `command` | Members | Results |
|---|---|---|
| `new_session` | `tenant`, `policy`: names. `lifetime_seconds`: a whole number from 1 to 604,800 | `session`: the session's name. `token`: its session token, shown this once |
| `end_session` | `session`: a session's name | |
| `approvals` | | `requests`: a list, described below |
| `agent_door` | | `address`: where the gateway's agent door listens, such as `127.0.0.1:8700` |
| `model_door` | | `address`: where the gateway's model door listens, such as `127.0.0.1:8701`. Refused by a gateway that has none |
| `approve` | `approval`: a request's name | |
| `deny` | `approval`: a request's name | |
| `resolve` | `operation`: an operation key. `effect`: `"happened"` or `"did_not_happen"`. `answer`, optional: at most 16,384 characters | |
| `record_events` | `session`: a session's name. `source`: `"session_runner"`, `"sandbox_runtime"` or `"sandbox_program"`. `events`: a list of at least one event | `recorded`: how many events were added to the record |

```
{"command":"new_session","lifetime_seconds":3600,"policy":"clerk","tenant":"tenant-a"}
{"ok":true,"session":"0123456789abcdef0123456789abcdef","token":"<64 hexadecimal characters>"}

{"command":"approve","approval":"9f8e7d6c5b4a39281706f5e4d3c2b1a0"}
{"ok":true}

{"command":"approve","approval":"9f8e7d6c5b4a39281706f5e4d3c2b1a0"}
{"error":"no request of that name is waiting: it was used, its time ran out, or there never was one","ok":false}
```

**`new_session`.** The policy must be one the policy file holds. The token is in the answer and nowhere else: the gateway stores only its hash. Whoever starts the sandbox hands the token to the sandbox runtime; the agent never holds it.

**`end_session`.** From the moment the answer comes, the session's token is not valid, no intent is written for the session and no request for approval is opened for it. A call whose intent was already written is carried through. The requests for approval that the session opened are removed, approved ones too, and a call of the session that was waiting on one of them ends as denied, with the reason `session_ended`. With a tool shared across its tenant, a call can wait on a request another session opened; [decision 0018](../docs/decisions/0018-the-approval-queue.md) says what becomes of it. A session can be ended once: ending one that is not there, or was ended before, is answered `"ok":false` with an error that begins `no session of that name is there to end`. A program that takes a session down, and may come to do it twice, can count that answer as done; the session runner does.

**`agent_door`.** The address the agent door listens at, said by the gateway that holds it. Whoever starts a sandbox asks here and points the sandbox at this address, and at no address taken from anywhere else. A program that merely listens on some port of the machine cannot answer at this socket, so it cannot have a sandbox, and the session token that the sandbox runtime attaches, pointed at itself. Added in stage 3; it changes nothing in the gateway.

**`model_door`.** The same, for the model door, and for the same reason: a sandbox's model exit is pointed at this address and at no other, and the session's token is sent there. A gateway that was started without a model door answers `"ok":false` with `this gateway has no model door`. The session runner then seals no session, since a sandbox has no other way to a model.

**`approvals`.** Each request in the queue, as an object:

| Member | Meaning |
|---|---|
| `approval` | The request's name: what `approve` and `deny` take |
| `standing` | `waiting`, `approved` (and not used yet) or `denied` |
| `tenant`, `session`, `tool` | Who asked, and for which tool. For a tool shared across its tenant, the session is the one that asked first |
| `arguments` | The call's arguments in canonical form, as a string: the bytes that would be sent |
| `why` | Why a person is needed, such as `amount_minor is above 10000` |
| `operation` | The operation key |
| `runs_out_in_ms` | How long the request can still be answered and used |

**`approve` and `deny`.** A request is answered once. An answer cannot be changed, and a request whose time has run out cannot be answered. A yes lets the call it was asked for be sent once.

**`resolve`.** For an operation that is unresolved: it was sent, or may have been, and nobody could learn what became of it. `gateway show-unresolved` lists them with their keys. `"happened"` makes the operation done, and `answer` is what the same call is told from then on. `"did_not_happen"` lets one more attempt be made. **That is the operator's own promise that the earlier attempt had no effect and never will; the gateway cannot check it.** An operation that is done, failed or unknown to the ledger cannot be settled, and one that is settled cannot be settled again. An operation is not settled while a call for it is being handled: `resolve` waits up to five seconds for that call to end, and is then refused with `a call for that operation is being handled`. Nothing was done; send it again.

**`record_events`.** How the events of the three sources other than the gateway reach the record ([events, version 1](events/README.md)). The session runner sends it. Added in stage 4.

```
{"command":"record_events","events":[{"event":"command_started","number":3,"seen_at":1796256003120}],"session":"0123456789abcdef0123456789abcdef","source":"session_runner"}
{"ok":true,"recorded":1}
```

- **Whoever is at the door says which source the events are from, and the gateway says the rest.** Each event carries `event`, `number`, `seen_at` and the members of its kind. The gateway adds `version`, `at`, `source`, `standing`, `tenant` and `session` itself. An event that carries any of those six is refused, and so is a kind that the named source may not say. The source `"gateway"` cannot be named.
- **The events of one command are taken all or none.** If one is refused, none is recorded, and the error says which.
- **A source's numbers must go up.** The first `number` must be greater than the last one recorded for that source and session, and each one greater than the one before. A jump is accepted: it is how a source says that events of its own are missing.
- **One session takes only so many events of each source:** 200, 20,000 and 2,000, in the order the sources are named above. A command that would go past that is refused whole.
- **The session must be one the gateway made. It may have ended:** a sandbox is taken down, and its log read, after its session is ended.
- A command is at most 65,536 bytes, so events are sent a few at a time.

The door believes its caller about the source, as it believes its caller about everything else: whoever can use the socket is the operator. What keeps a program in a sandbox from being recorded as observed is that it cannot reach this door, and that the session runner hands in what the program printed under the source `sandbox_program` only.

## What the door does not do

- It does not say who the operator is. Whoever can use the socket is the operator.
- It does not tell the operator when a request is waiting. `approvals` has to be asked.
- It does not show or check the ledger or the record. `gateway show-ledger`, `show-unresolved`, `check-ledger`, `check-record` and `export-record` read the store's file, and work when the gateway is stopped.
- It does not change policy. The policy file is read when the gateway starts.
