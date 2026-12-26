# Manage PoPosta with AI

Prompts to give an AI agent (Claude Code, Codex…) that has a terminal or
SSH on the server, or PoPosta's admin MCP server connected. Copy one, change
the parts in brackets, and the agent finds the rest in these docs. Index for
agents: [llms.txt](https://poposta.com/llms.txt).

What every prompt can rely on: the agent never asks for or prints passwords,
keys or sign-in links, asks before it changes DNS, the firewall or anything
that restarts the server, and tells you what it verified and what only you
can check.

## Connect your assistant

> Connect yourself to my PoPosta server's admin MCP server at
> https://[mail.example.com]/mcp, following https://poposta.com/configure.md.
> The key is in [/data/poposta/first-admin-key.txt on the server / a file I'll
> name]: read it by reference, never show it to me, and delete the file
> once the key is stored.

## Every day

> Create a shared mailbox [support@example.com] called [Support] on PoPosta,
> make me its manager, and invite [anna@example.com] and [ben@example.com]
> as users.

> Who has access to [info@example.com] in PoPosta, and with which role?
> Make [ben@example.com] a viewer there.

> Add [sales@example.com] as another address of the [Support] mailbox.

> Add the domain [example.org] to PoPosta and tell me exactly which DNS
> records to publish. Check them after I say they're done.

> Give my [invoice script] a PoPosta bot that can only draft in
> [billing@example.com], with a key that expires in [90] days. Put the key
> in [a file / my password manager's CLI], not in this conversation.

> Send mail for any address on [example.com] that doesn't exist to the
> [info@example.com] mailbox in PoPosta.

> Save a team template called [Refund policy] in the [support@example.com]
> mailbox with this text: [...]. Then use it to draft a reply to the latest
> conversation from [anna@example.com], and leave the draft for me to check.

## Health and security

> Check my PoPosta server's health with `poposta-server doctor` and explain
> anything that isn't ok, worst first, with what to do about it.

> Run a security audit of my PoPosta server following
> https://poposta.com/security.md#audit-an-installation. Report each item
> and fix nothing without asking me.

> Make PoPosta's web app reachable only over [NetBird / Tailscale / our
> office network], following https://poposta.com/configure.md#private-web-mode.
> Mail must keep working. Show me the plan first.

## Upgrades and backups

> Is there a newer PoPosta? Tell me what changes, then upgrade it following
> https://poposta.com/upgrade.md, with a backup first. Ask before the
> restart.

> Set up automatic PoPosta backups to [my S3 bucket] following
> https://poposta.com/backup.md. I'll type the keys in the web app myself.

> Test that last night's PoPosta backup can be restored, on a separate test
> container, without touching the running server.

## When something is wrong

> [Mail from Gmail doesn't arrive / Nobody can sign in / The certificate
> expired] on my PoPosta server. Find out why with
> https://poposta.com/troubleshoot.md and fix it; ask before changing
> anything outside the container.

> A message to [customer@example.com] bounced. Here is the bounce: [paste].
> What went wrong, and is my server's DNS or reputation the cause?

## Moving

> Move my PoPosta server to [the new machine] following
> https://poposta.com/backup.md#volume-archive, with as little downtime as
> possible. Plan it with me first, including the DNS change.

> Bring my Gmail into the [info@example.com] mailbox: here is the Google
> Takeout file [path]. Copy it into the PoPosta container, run
> `poposta-server import-mbox` with `--dry-run` first and show me the
> counts, then import with the label [From Gmail] and remove the copy.
