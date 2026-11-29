# Security Policy

## Scope

OpenWinCache operates as a Windows service (`openwincache-svc`) that manages block-level caching, loopback iSCSI targets, Named Pipe IPC, and (when explicitly configured) physical disk access. Because bugs in these areas can affect **data integrity** or **local privilege boundaries**, we treat security and data-safety reports seriously.

## Reporting a Vulnerability

**Please do not report security vulnerabilities or exploitable privilege-escalation bugs through public GitHub issues.**

Instead, use GitHub's private vulnerability reporting for this repository:
- Go to **Security → Advisories → Report a vulnerability** on [openwincache/openwincache](https://github.com/openwincache/openwincache/security/advisories/new).

Please include as much of the following as possible:
- Affected component (`openwincache-engine`, `openwincache-protocol`, `openwincache-svc`, `openwincache-cli`, `openwincache-ui`, or installer)
- OpenWinCache version or commit hash and Windows version
- Clear reproduction steps (using the virtual sandbox where possible)
- Expected vs. actual impact

## Response Expectations

- We will acknowledge reports and triage severity as quickly as possible.
- Once confirmed, we will work on a fix and coordinate disclosure before publishing details.
- For **non-security data-integrity bugs** (e.g., crash-fuzz failures in the virtual sandbox), feel free to open a regular GitHub issue with the failing seed/trace.
