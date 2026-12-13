# Security policy

## Reporting a vulnerability

Report a vulnerability privately, through GitHub's form for this repository: [report a vulnerability](https://github.com/zundehq/zunde/security/advisories/new). A report sent there is seen only by the maintainers. Do not open a public issue, pull request or discussion about it.

Include as much of this as you can:

- The part affected (the gateway, the session runner, `core`, the store, an adapter, the sandbox's policy, or one of the programs `agent`, `evaluate` and `dashboard`) and the commit you found it on.
- What an attacker can do with it, and what they need first.
- How to reproduce it, or the code that shows the path.
- The files that matter, such as the policy, the tool contracts or the model provider file, with every credential and any personal information removed.

The maintainers acknowledge a report, assess it, ask for more if they need it, and agree a date of disclosure with you. Keep the details private until that date.

## What matters most

The platform keeps an agent in a sandbox whose only ways out lead to one gateway, and the gateway checks, records and carries out every call at most once. A report matters most when a program in a sandbox can:

- reach anything but the gateway, or reach the gateway other than through its two exits;
- get a call past the session's policy, its caps or an approval, or have an effect carried out twice;
- get hold of a credential, the model's key or another session's token;
- change, hide or forge what the record says happened.

A vulnerability in the sandbox runtime, OpenShell, or in Podman, a harness or a library the platform uses, belongs with that project. Tell us too if it affects the platform.

## Supported versions

Nothing is released yet. Reports are taken against the latest commit of `main`.
