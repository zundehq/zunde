# store-sqlite

## What it is

Durable storage for the ledger, for the record's events, for sessions with their counts of calls, for the count of reads, for memos and for what sessions use of their model: one SQLite file, called the store. It implements the eight storage interfaces that `core` defines, and decides nothing itself.

What it must get right is what `core` relies on:

- **Durable means durable.** A write returns only after SQLite has flushed it to disk.
- **Entries and events are only added.** The database itself refuses to change or delete a ledger row or an event.
- **A ledger entry and the event that reports it are one step.** Both are durable or neither is. So are making a session and its event, and ending one and its event ([decision 0024](../../docs/decisions/0024-the-record-lives-in-the-store.md)).
- **Each event is chained to the one before,** as each entry is, and a source's events for one session are taken all or none, in rising numbers, up to the most `core` allows.
- **One intent and one settlement for each attempt,** refused by a unique index whoever tries.
- **The ledger and the record can be read as they were at one moment** (`as_at_one_moment`), while a gateway goes on writing to the same file. The record check needs that: an entry written between its reading of the ledger and its reading of the events would look like a change.
- **Each entry is chained to the one before** with the hash `core` computes.
- **A session's entries can be read together** (`entries_of_session`): every entry of every operation the session wrote an intent for. It is what a session's caps are checked against, and an index finds the intents.
- **A read that was counted stays counted.** A session's reads of a tool that only reads, and its calls of the gateway's own tools, are a row each, added before the read or the call is answered. The database itself refuses to change or delete one. The rows are not chained: see "Not kept" below.
- **The file is what this version laid out.** A file whose tables, indexes or triggers differ is refused when it is opened. This is layout 7. A store of an earlier layout is refused and not converted ([decision 0019](../../docs/decisions/0019-store-layout-2-with-no-conversion.md), 0024 for layout 3, [0028](../../docs/decisions/0028-caps-and-time.md) for layout 4, 0029 for layout 5, [0030](../../docs/decisions/0030-the-gateways-own-tools-memory-and-session-status.md) for layout 6, and [0033](../../docs/decisions/0033-the-model-door.md) for layout 7).
- **A flag is written once, and stays.** `flag_session` sets when a session was first handed untrusted content and where the ledger stood then, and adds the event that reports it, in one step that holds the store against every other writer. The database itself refuses to lift or move a flag, and to delete a session's row or write a second row with its name or its token, which would leave the session's name with no flag. It does not refuse a direct statement that changes a row's own name or token: the gateway has none. `flagged_sessions` hands the flags to the check afterwards ([decision 0029](../../docs/decisions/0029-the-untrusted-content-gate.md)).
- **A call is counted in one step, and stays counted.** `count_call` adds one to the session's count of calls if the session is below the cap it is handed, and adds nothing if it is not, in one transaction that holds the store against every other writer. With the count that reaches the cap it adds the event that says the session has no calls left. The database itself refuses any change to a count but one up by one ([decision 0031](../../docs/decisions/0031-a-cap-on-all-of-a-sessions-calls.md)). As for the flag, it does not refuse a direct statement that changes a row's own name or token: a row of the old name could then be written anew, with a count from nothing.
- **A model call takes its room in one step, and is counted in one step.** `reserve_model_call` reads what the session's model calls have used, asks `core` whether the caps it is handed have room for one more, and writes the reservation, in one transaction that holds the store against every other writer. So of two calls that both want the last of the room, the second finds what the first reserved. It does not look at the session: the gateway does that just before, in the same hold of the store. `count_model_call` writes what a call that reserved is counted as, once, together with the event that tells of the call's end. A session's use is each call's count, and the reservation of every call that has none. The database itself refuses to change or delete a row. The rows are not chained: see "Not kept" below.
- **Memos are only added.** The database itself refuses to change or delete one. `newest_memo` hands back the memo added last for a tenant under a name, and nothing older. The rows are not chained: see "Not kept" below.
- **A session is ended in the store.** Ending one and writing an intent both use the store, one at a time, so no intent is written for a session after the operator has been told it is ended.
- **The store is on a real disk.** Its folder must be on one of three filesystems: ext4, xfs or btrfs (`src/filesystem.rs`). Anything else is refused: a memory filesystem, a network one, a Windows drive mounted into WSL 2.
- **The store is private.** A store, or either of the two files SQLite keeps beside it, that anyone but its owner can read or write is refused.
- **One store has one name.** `real_location` turns a path into the store's real location, and refuses a path that is itself a link. The gateway takes its lock beside that location.

See [decision 0004](../../docs/decisions/0004-ledger-storage-sqlite.md) and [decision 0014](../../docs/decisions/0014-where-the-store-may-live.md).

## What it may import

`core`, and `rusqlite`. Nothing above it: not the gateway.

## Which invariants it owns

- **Invariant 6**, the part `core` cannot see: that an intent reported durable is on a disk that outlasts a restart, and that a second intent for the same attempt cannot be stored.
- **Invariant 12**, the half about the ledger and the record: it stores each entry's and each event's hash and its predecessor's, writes a ledger entry and the event that reports it together or not at all, refuses to change or delete either, and hands the whole ledger and the whole record back for checking.
- **Invariant 15**, a second guard: events that are handed in together are stored only if all are of the source and the session they were handed in for, and only within that source's count and limit (`record_handed_in`). The operator door has already refused an event of another source or kind, or one that says what only the gateway may say; the count and the limit are checked here only, with `core`'s rule, in the step that adds the events.
- **Invariant 10:** it stores the hash of a session token, never the token.
- **Invariant 16**, the part `core` cannot see: that a read reported as counted is on disk before it is asked for, and that what it hands back as a session's entries is all of them.
- **Invariant 16**, for the calls in all: that the count and the look at the cap are one step, so that calls made at once cannot each find the last of the room, and that a count reported as made is on disk before anything else is done for the call.
- **Invariant 20**, the part `core` cannot see: that the look for room and the reservation are one step, so that calls made at once cannot each find the last of the room; that a reservation reported as written is on disk before anything is sent on; that a call's count and the event of its end are both durable or neither; and that no row of a model call is changed or deleted.
- **Invariant 19**, the part `core` cannot see: that a memo reported as added is on disk, that the memo handed back for a name is the one added last for that tenant, and that no memo is changed or deleted.
- **Invariant 17**, the part `core` cannot see: that a flag reported as written is on disk before the answer is handed over; that it names the ledger's place at that very moment, so that no intent can fall between the two; and that a flag is never lifted.

## How to test it

```
cargo test -p platform-store-sqlite
```

31 tests. Twenty-five each use a store of their own under the build folder, `target/test-stores/`; the temporary folder is not used, because on the machine these ran on it is kept in memory, where a store is refused. Six test the filesystem check against a mount table written by hand.

**The approval queue is not here.** It is kept in the gateway's memory ([decision 0018](../../docs/decisions/0018-the-approval-queue.md)).

**Not kept:** a chain over the count of reads, over a session's count of calls, over the memos, or over the rows of model calls. Someone who edits the file behind the store's guards could lower a count or change a memo, and no check would show it. What each model call counted as is also in the record, which is chained. The ledger and the record are chained. These are not ([decision 0028](../../docs/decisions/0028-caps-and-time.md)).

**Not tested:** whether a write survives a power cut. Killing a process does not show that, because the operating system stays up. See [facts.md](../../docs/facts.md).
