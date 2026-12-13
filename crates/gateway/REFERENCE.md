# gateway: reference

What does not fit on the one page of [README.md](README.md): every file, how to run the gateway, the operator's commands, and where each invariant is kept.

## The files

| File | What it does |
|---|---|
| `main.rs` | The fourteen commands, and their options |
| `serve.rs` | Start-up: every check that must pass before a door opens |
| `gateway.rs` | What one running gateway holds, shared by the threads that answer requests. It hands the store out in two ways: a narrow view for a tool call, and the whole of it for the operator door |
| `http.rs` | Reads one HTTP request strictly and writes one reply, for the two doors a sandbox can reach |
| `agent_door/` | Finds out who is calling, speaks the tools part of MCP |
| `model_door/` | One model call, step by step (`mod.rs`), and the model provider: its file, what is sent on, what is passed back, and the watch for the key in a reply (`provider.rs`); and the connection to a provider that has a name: TLS 1.3 alone, the trusted roots, and a handshake that ends before anything is written (`tls.rs`) |
| `operator_door.rs` | The socket on the host. Reads one command to its end, strictly, and carries it out. **The only file that makes or ends a session, answers a request for approval, settles an operation on the operator's word, or takes in the events another source hands in,** and the only one that can make the proof those actions ask for |
| `tool_call.rs` | One tool call, step by step, with the count that comes before the steps and the three tools the gateway answers itself. **Start here** |
| `approval_queue.rs` | Where a call waits for the operator, and the queue in memory |
| `outside.rs` | The connector: sends an attempt, using up its permit, asks what became of one, and asks for a read, using up its read permit. For a tool bound to a version, its reply may say that the call was refused as stale |
| `vault.rs` | The credentials for outside systems |
| `record.rs` | The gateway's part in the record: writes its own events, counts the requests it rejected and what it could not write, adds the source and the session to an event that was handed in, and checks the whole record |
| `ledger_check.rs` | Checks a stored ledger from end to end, and that no tool's scope differs from the one its operations were recorded under, and that no tool with operations is now declared as one that only reads |
| `in_flight.rs` | One call at a time for one operation |
| `lock_file.rs` | One gateway for one store, and for one operator door |
| `private_path.rs` | Whether anyone but the gateway's own account could change what is at a path, or put something else in its place |
| `gate_check.rs` | Checks the untrusted-content gate after the fact: the record, for an answer handed to a session that was not flagged first, and the ledger, for an intent the policy does not grant a flagged session |
| `operator_commands.rs` | The operator's side of each command: six speak to the operator door, six read the store's file, one reads an export |
| `crash_point.rs` | The eight places a build made for tests can be told to stop at: six in a tool call, two in a model call |
| `clock.rs`, `random.rs` | The time, the time since the gateway started, and random bytes for a new session and a new request |

[docs/tour.md](../../docs/tour.md) follows one tool call through these files.

## Running it

```
cargo build -p platform-gateway
gateway serve --store FILE --contracts FOLDER --policy FILE --vault FILE
              --listen 127.0.0.1:PORT --operator-door SOCKET
              [--model-door 127.0.0.1:PORT --model-provider FILE]
              [--outside-wait-ms N] [--store-wait-ms N]
              [--approval-wait-ms N] [--approval-lifetime-ms N]
```

What `serve` needs, and refuses to start without:

| Option | What it must be |
|---|---|
| `--store` | A path on ext4, xfs or btrfs, not a link. `serve` makes the store if there is none, private to its owner, and refuses one that others can read or write |
| `--contracts` | A folder of tool contracts, one `.json` file each ([contracts/tool-contract.md](../../contracts/tool-contract.md)). Neither the folder nor a contract may be changeable by anyone but its owner |
| `--policy` | The policy file ([contracts/policy.md](../../contracts/policy.md)). It may not be changeable by anyone but its owner, and every policy in it must be one the gateway can apply in full to the tools it offers |
| `--vault` | A JSON file of names and credentials, such as `{"payments": "fake_cred_0123abcd"}`, that only its owner can read. It must hold every credential a contract names |
| `--listen` | A loopback address |
| `--operator-door` | Where the operator door's socket is made. Its folder must be one that only its owner can enter, and the whole path at most 107 bytes. A socket left by a gateway that stopped is replaced. A socket that another program is listening at is not, and neither is anything else at that place |
| `--model-door` | A loopback address for the model door. Given together with `--model-provider`, or not at all. A gateway without one has no model door, does not start on a policy that grants model calls, and gets no sealed session from the session runner |
| `--model-provider` | The model provider file ([contracts/model-provider.md](../../contracts/model-provider.md)): where model calls are sent on, and under which credential of the vault. It may not be changeable by anyone but its owner, and the vault must hold that credential. If it names a provider by its name, the gateway reads the trusted roots as it starts, the machine's own or the file given as `roots`, and does not start without at least one; a file given as `roots` is held to the rule below this table |
| `--outside-wait-ms` | How long one request to an outside system may take. 10,000 unless given. A session with less of its time left than this is sent nothing more |
| `--store-wait-ms` | How long one use of the store waits while another program holds its file. 2,000 unless given |
| `--approval-wait-ms` | How long one tool call waits for the operator before it ends as held. 10,000 unless given; at most 600,000 |
| `--approval-lifetime-ms` | How long a request for approval can be answered and used. 600,000 unless given; at most 86,400,000, which is a day |

**Every path in that table is refused if anyone but the gateway's account, or root, could change what is there or put something else in its place.** That means: the path is a link; or the file, its folder or any folder above it belongs to another account; or any of them can be written to by its group or by everyone. A folder further up may be open to all if it is sticky, as `/tmp` is. The message names the file or folder and gives the `chmod go-w` that mends it. On a machine where new folders are writable by their group, that command has to be run before the gateway will start.

Only fake outside systems, on this machine, can be reached. **The model provider is the one thing the gateway reaches beyond this machine,** over TLS 1.3, by the name in the model provider file ([decision 0034](../../docs/decisions/0034-tls-to-the-models-provider.md)).

## The operator's commands

Six go through the operator door of a running gateway ([contracts/operator-door.md](../../contracts/operator-door.md)):

```
gateway new-session --operator-door SOCKET --tenant NAME --policy NAME --lifetime-seconds N
gateway end-session --operator-door SOCKET --session NAME
gateway approvals   --operator-door SOCKET
gateway approve     --operator-door SOCKET --approval NAME
gateway deny        --operator-door SOCKET --approval NAME
gateway resolve     --operator-door SOCKET --operation KEY --effect happened|did_not_happen [--answer TEXT]
```

| Command | What it prints |
|---|---|
| `new-session` | The session token, alone, on standard output, this once. The session's name is on standard error |
| `approvals` | One line of JSON for each request: its name, its standing, who asked, the tool, the exact arguments, why a person is needed, and how long it has left |
| `approve`, `deny` | That it was done. An answer cannot be changed |
| `resolve` | That the operation is settled on the operator's word. **`did_not_happen` lets one more attempt be made, and nothing checks it** |

The door has three more commands that no command of this program sends. `agent_door` answers with the address the agent door listens at, and `model_door` with the model door's, if the gateway has one: the session runner asks both before it points a sandbox at the gateway, and again while the session runs. `record_events` takes in the events of the sources other than the gateway.

Six read the store's file and need no running gateway:

```
gateway show-ledger     --store FILE
gateway show-unresolved --store FILE
gateway check-ledger    --store FILE
gateway check-record    --store FILE [--continues PLACE:HASH]
gateway check-gate      --store FILE --policy FILE --contracts FOLDER
gateway export-record   --store FILE [--session NAME] [--after PLACE]
```

They refuse a path where there is no store, and a store that someone else could have changed. `show-unresolved` lists each operation that waits to be settled, with the key that `resolve` takes.

`check-record` checks the ledger and the whole record, and prints the record's head: the place and hash of its newest event. It checks the ledger first, and then the record against the ledger with both read as they are at one moment, so it can be run while the gateway serves and writes. The number of entries it prints is the ledger's at the first of those readings. Given a head that was noted earlier, with `--continues`, it fails unless the record still holds that hash at that place, which is what shows a record whose end was cut off or that was replaced by an older copy. `export-record` prints the record as lines of JSON ([contracts/events/](../../contracts/events/README.md)). With `--session` it prints one session's events, and it refuses a name the record holds no event of, unless `--after` is given: then an export of nothing says only that nothing of that session stands after that place.

`check-gate` checks the untrusted-content gate after the fact, each of its halves. It checks the ledger and the record first, as `check-record` does. Then it reads the record from its first event, with the contracts, and looks for a call that handed over an answer of untrusted content to a session the record had not flagged before. And it reads which sessions were flagged and where the ledger stood then, with the policy file, and looks for an intent written for a flagged session that the policy does not grant one. It prints each thing it finds as a line of JSON and then fails. It does not ask the gate what it decided. It cannot find a read that was asked for when it should not have been, nor judge a call whose end is not in the record. It judges by the policy file and the contracts it is given, and stops with an error if they hold no contract for a tool whose call the record says ended as done or failed ([decision 0029](../../docs/decisions/0029-the-untrusted-content-gate.md)).

One reads a file of exported lines, and neither a store nor a gateway:

```
gateway rebuild --export FILE
```

`rebuild` says what an export tells: one line about the export, one for each session in it, one for each operation. It works every line's hash out again and refuses the file at the first line whose hash is not that of what the line says, or that does not name the hash of the line before it where the two follow each other. That finds damage, and a change made without working the hashes out again. A line changed on purpose, with its hash worked out again, passes wherever the line after it is not in the file, and a line put in where places are left out is not told from one that belongs there. It puts three counts of a session's tool calls side by side, the gateway's, the sandbox edge's and the program's own, and names what the export does not hold ([contracts/events/](../../contracts/events/README.md#a-run-rebuilt-from-an-export)). The reading itself is `core`'s, in `record::rebuild`; this program opens the file and prints.

**When a command through the door fails, it says which of three things happened.**

| It says | What that means |
|---|---|
| `the gateway did not do it:` and the reason | The gateway answered, and nothing was done. One reason is `the operator door is busy`: it had 16 connections already. Run the command again |
| `did not answer in time` | Nothing came back in thirty seconds. **The command may or may not have been carried out.** Look, with `approvals` or `show-unresolved`, before running it again |
| `closed the connection without an answer` | The same, and the gateway may have stopped |

## Which invariants it owns

- **Invariant 1:** no request reaches the MCP layer without a valid session (`agent_door/mod.rs`).
- **Invariant 3:** the operator's actions are called from `operator_door.rs` and from nowhere else, and no file of the agent door or of the model door names it. The compiler keeps most of that: the functions for those actions ask for an `AtTheOperatorDoor`, which only that file can make (`operator_door.rs`, `gateway.rs`, `approval_queue.rs`). The door is a socket that only its owner can use, in a folder only its owner can enter, at a path nobody else could replace.
- **Invariant 4:** an unlisted tool or unfit arguments end the call before anything is written (`tool_call.rs`, step 2).
- **Invariant 5:** until a call's intent is durable it sends nothing, and an error ends it as refused; once it is durable, an error leaves the operation unresolved (`tool_call.rs`). And the gateway does not start on files it cannot trust (`serve.rs`, `private_path.rs`, `lock_file.rs`).
- **Invariant 6**, the order of the steps: intent, then permit, then send, and one send for one permit (`tool_call.rs`, `outside.rs`). One gateway for one store (`serve.rs`).
- **Invariant 7:** only a definite answer is a receipt (`outside.rs`). The operator's resolution is recorded as the operator's (`operator_door.rs`).
- **Invariant 9**, the waiting: a call waits holding its turn, and ends as held when no yes comes (`approval_queue.rs`; `tool_call.rs`, step 6). The session is looked at again before the intent is written (step 7).
- **Invariant 13**, the applying: policy at steps 2 and 4, before the ledger is searched (`tool_call.rs`); a session is shown only the tools its policy lists (`agent_door/mcp.rs`); no start on a policy that cannot be applied (`serve.rs`). A read takes steps 2 to 4 as any call does, and needs a consent before it is asked for (`tool_call.rs`, `read_afresh`).
- **Invariant 16**, the applying: the ledger is handed the caps of the session's own rule and writes the intent in one use of the store, after the session's time (`tool_call.rs`, step 7, `time_to_ask`); a read is counted in the use of the store that gives its permit (`read_afresh`); the time left is compared with the wait for one answer (`time_to_ask`). No start with a tool that has operations declared as one that only reads (`ledger_check.rs`).
- **Invariant 16**, for the calls in all: every tool call is counted at the agent door before anything else is done for it, the ones whose headers disagree with their body too (`agent_door/mcp.rs`; `tool_call.rs`, `count`). A session that is out of calls gets an error and a count, and no event; a call that could not be counted is refused (`refuse_uncounted`).
- **Invariant 18**, the reporting: only the reply for a tool bound to a version may say `stale`, and only beside "did not happen" (`outside.rs`); the refusal is recorded as a receipt before it is told, and told as failed with the reason `stale` (`tool_call.rs`, step 9).
- **Invariant 19**, the applying: the gateway's own tools are loaded beside the ones from contract files, and a file under one of their names stops the start (`serve.rs`); a call of one passes steps 2 to 6 like any other and is then answered in one use of the store, after the session's time, the second look at its flag, and an answer permit, which counts the call (`tool_call.rs`, `answer_myself`).
- **Invariant 17**, the applying: every call's end passes `hand_over`, which flags the session before an answer that is untrusted content is handed to it, and does not hand the answer over if the flag cannot be written, which the call's event then says (`tool_call.rs`, `handle`); policy judges the session as it was when the request arrived (step 4); a call that needs a person because its session is flagged asks for a request that tells of the flag, and gets nothing from one that does not (step 6, `consent_for`); a call judged before its session was flagged is not carried out after (step 7, `time_to_ask`). The check afterwards reads the store, the policy file and the contracts, and not the gate (`gate_check.rs`).
- **Invariant 8**, at the door: a header that disagrees with the body (`agent_door/`); one request for each connection (`http.rs`).
- **Invariant 10:** the credential goes into the request to the outside system and nowhere else; an answer that repeats it is withheld (`outside.rs`, `vault.rs`), and no event of the gateway's holds what a caller sent (`record.rs`). The model key goes onto a model call as it is sent on and nowhere else, and a reply that holds it is cut off (`model_door/provider.rs`). It is written to a provider that has a name only after the provider has shown a certificate for that name that a trusted root vouches for (`model_door/tls.rs`).
- **Invariant 20**, the applying: a model call is sent on only for a running session, only as the one request, only if it fits the session's model rule, and only after its room is reserved in one use of the store (`model_door/mod.rs`, steps 2 to 6); what is sent on is of the gateway's own making but for the body, and only a reply that is a message or a stream is passed back (`model_door/provider.rs`); a call is cut off when its session is over; the end of a reply is held back until the call is counted, and the count and its event are one step of the store (`model_door/mod.rs`, step 8). No start with half a model door, without the model's key, or on a policy that grants model calls when there is no door (`serve.rs`).
- **Invariant 12**, the half about the ledger and the record: it will not start on a ledger or a record that fails its check (`serve.rs`, `ledger_check.rs`, `record.rs`).
- **Invariant 15:** the gateway is the record's only writer, and it says what an event's source and standing are. An event that is handed in may not say its own source, standing, tenant, session, time or version, and may be only of a kind its source says; nothing is taken under the gateway's own name, and nothing at the agent door (`record.rs`, `stamped`; `operator_door.rs`, `record_events`). What it cannot write it counts and says in the next event it writes on its own, and requests it rejects are counted and not listed (`record.rs`).
