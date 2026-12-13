# The model provider file, version 1

The file that tells a gateway's model door where to send a session's model calls on, and under which credential. The operator writes it and gives it to the gateway with `--model-provider`, together with `--model-door`, the address the door listens at. A gateway that is given neither has no model door. The reasons are in [decision 0033](../docs/decisions/0033-the-model-door.md).

**Whoever can change this file can say where the model's key is sent.** So the gateway does not start unless the file is one that only its own account can change: not a link, and in no folder that another account can write to. It reads the file once, when it starts.

## The file

```json
{
  "format_version": 1,
  "at": {"host": "api.anthropic.com"},
  "credential": "model_key",
  "api_version": "2023-06-01",
  "beta_features": ["interleaved-thinking-2025-05-14"]
}
```

| Member | Value |
|---|---|
| `format_version` | `1` |
| `at` | Where model calls are sent on. One of three forms. `{"host": NAME}`: the provider's own name; calls go over TLS to port 443 of the address that name has. `{"host": NAME, "loopback_port": N}`: a provider of that name that answers over TLS at a port of this machine, for something that stands in for the provider; the name is not looked up, and the certificate must be made out to it all the same. `{"loopback_port": N}`: a port of this machine, from 1 to 65535, reached over plain HTTP, where a fake provider listens in the tests that are not about TLS. A name is two labels or more of lower-case letters, digits and `-`, joined by `.`, at most 253 bytes, and never an address in numbers: its last label is no number, written in tens or, after `0x`, in sixteens |
| `roots` | May be left out. The whole path of a file of trusted roots, in PEM: a provider's certificate must lead back to one of them, and to no other. Left out, the roots are the machine's own, `/etc/ssl/certs/ca-certificates.crt`. Only with a `host` |
| `credential` | The name the model's key has in the gateway's vault. The gateway does not start if the vault holds nothing under it, or if a tool contract names the same credential: the model's key is sent to the model's provider and to no tool's outside system. The key itself is never in this file |
| `api_version` | The one value of `anthropic-version` the door takes from a caller, and the value it sends on. Letters, digits, `-`, `.` and `_`, at most 64 |
| `beta_features` | The features a caller may name in `anthropic-beta`. A call that names another is refused. What is sent on is made of this list's own words. Each is written like `api_version`; at most 32; the list may be empty |

Every member but `roots` must be given, and there are no others. The file must be strict JSON: no name twice, nothing after its end.

## How a provider that has a name is reached

The reasons are in [decision 0034](../docs/decisions/0034-tls-to-the-models-provider.md) and, for the key exchange, [decision 0047](../docs/decisions/0047-the-model-doors-key-exchange-is-post-quantum.md).

- **Over TLS 1.3, and nothing older.** A server that answers in an older version is told so and gets nothing more.
- **With `X25519MLKEM768` alone, a key exchange that is post-quantum.** The gateway offers no other, so a server that does not speak it breaks off the handshake and is sent nothing.
- **Nothing of a model call is written before the handshake has ended:** not the request, and not the key. By then the server has shown a certificate that is made out to the provider's name, is good today, and leads back to one of the trusted roots. A server that cannot show one is sent nothing, and the call ends as one that never left the gateway: a 502 in the gateway's words, nothing used, and `provider_not_reached` in the record.
- **The trusted roots are read once, when the gateway starts.** Whoever can change them can say whom the gateway takes for the provider, so the file must be one that only the gateway's account can change, as this file must. A gateway whose provider has a name does not start if the roots cannot be read or hold no certificate.
- **Each call has a connection and a handshake of its own.** The gateway shows no certificate, resumes no session and offers HTTP/1.1 alone.
- **What is not looked at:** whether a certificate was withdrawn, and a trusted root's own dates.

A complete example: [model-provider/example-model-provider.json](model-provider/example-model-provider.json). Of its nine beta features, eight are the ones the harness of the Claude Agent SDK 0.3.335 named in its model calls on 4 December 2026, and was seen to name again on 5 and on 10 December, and the ninth, `structured-outputs-2025-11-13`, is the one the Vercel AI SDK 7.0.188 named in its model calls on 10 December 2026 ([docs/facts.md](../docs/facts.md)). A harness names the features it wants and does not ask first. A call that names one this list lacks is refused, so a release of the harness that names a new one gets no model call through until the operator adds the feature here or the harness leaves it out. Tests run each harness in its session image through a model door that lists exactly the example's features, so the example fails a test when it no longer covers a harness.

**The list is the gateway's, not a session's or a harness's.** A feature in it may be named in a model call of any session, by any program in the sandbox. The example's list is what two harnesses need together; an operator who runs one of them can leave the other's out. Of the ninth, by the provider's own page on 10 December 2026 ([docs/facts.md](../docs/facts.md)): it belongs to an older form of asking for a reply that fits a schema, a member `output_format`, which this gateway refuses as a member it does not send on. The form in use, a schema under `output_config` or `strict` on a tool, needs no beta feature, and a session could ask for it before the feature was listed, since `output_config` is sent on unread and a tool's `strict` is not looked at. So listing the feature lets this harness's calls through and opens nothing more. With that form the provider keeps a worked-out copy of the schema for up to a day and adds a short text of its own to the system prompt; what the call uses is still counted from the provider's own usage.

## What the door then does with a model call

| What a caller sends | What the door does |
|---|---|
| Anything but `POST /v1/messages`, with or without `?beta=true` | Refuses with 404, or 405 for another method |
| A request with an `Origin` | Refuses with 403 |
| No token of a running session in `x-api-key`, or the header twice | Refuses with 403 |
| A session whose policy has no `model` member | Refuses with 403 |
| Another `anthropic-version`, none, or the header twice | Refuses with 400 |
| A beta feature that is not on the list, or `anthropic-beta` twice | Refuses with 400 |
| A request that is not well-formed HTTP, or whose body is over 8 MiB | Refuses, as the agent door does: 400, or 413 for the size |
| A body that is not strict JSON | Refuses with 400 |
| A member that is not on the door's list, a model the policy does not name, `max_tokens` below 1 or above what the policy lets one reply hold, no `messages`, a `stream` that is not `true` or `false`, a tool that the caller does not run itself | Refuses with 400 |
| A call for which the session's caps leave no room | Refuses with 429 |
| A call when the store cannot be asked | Refuses with 503 |
| A call that fits, with room | Reserves the room, sends the call on, and passes the reply back |

Every refusal is in the form of the provider's own errors, `{"type":"error","error":{"type":"...","message":"..."}}`, and the 400, the 403 and the 429 carry `x-should-retry: false`; the 502 and the 503 do not. Nothing is sent on for a call that is refused, and nothing is reserved.

**The members of a body that are sent on:** `context_management`, `max_tokens`, `messages`, `metadata`, `model`, `output_config`, `stop_sequences`, `stream`, `system`, `temperature`, `thinking`, `tool_choice`, `tools`, `top_k`, `top_p`. The list is in one place, `crates/core/src/model_call.rs`. A tool in `tools` has no `type`, or the type `custom`. In `messages` and in `system`, three things are refused wherever they stand, but for what is inside a member named `input` or `input_schema`. A `source` that is an object and has another type than `base64`, `text` or `content`: one of the type `url` would have the provider fetch that address itself. A member named `file_id`, which names a file kept at the provider. And an object of the type `tool_definition` whose `definition` is not a tool the caller runs itself, with no `type` or the type `custom`. Nothing else in them is looked at.

**What goes to the provider** is the body, as the bytes that were checked, and these headers and no others: `Host`, `Content-Type: application/json`, `Anthropic-Version`, `Anthropic-Beta` if the call named a feature, `Accept-Encoding: identity`, `Content-Length`, `Connection: close`, and `X-Api-Key` with the key from the vault.

**What comes back to the caller** is the provider's status and body, in chunks, with these headers: `Content-Type`, `Cache-Control: no-store`, and of the provider's own only `request-id`, `retry-after` and `x-should-retry`, each only if it is of the expected shape. A reply that is neither `application/json` nor `text/event-stream`, that says it is compressed, or whose framing is not plain, is not passed on: the caller gets a 502 in the gateway's words.

## Limits

| Limit | Value |
|---|---|
| Connections to the door at once | 64 |
| A call's body | 8 MiB |
| How long a provider has to take the connection, the TLS handshake included | 10 seconds |
| How long a provider may say nothing | 10 minutes, and never longer than the session has left |
| How often a call under way looks whether its session still runs | Once a second |

What a call counts as against its session's caps is in [policy.md](policy.md#what-a-session-may-use-of-its-model). The event of a call's end is [`model_call_finished`](events/README.md).
