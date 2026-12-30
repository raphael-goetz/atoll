# Reporting a security issue

Open [Atoll on GitHub](https://github.com/raphael-goetz/atoll) and choose
**Security → Advisories → Report a vulnerability**. Keep details out of
public issues, pull requests and discussions.

If the private form is unavailable, open a question under **Issues** asking
only “How can I reach the maintainer privately about a security issue?”
Leave out the affected feature and all other details.

## What to report

Report anything that could let someone act without permission, read private
player or staff data, escape a game’s limits, tamper with updates or backups,
or take a network offline remotely. If you're unsure, use the private form.
For ordinary crashes and gameplay bugs, use the public bug form.

Include the Atoll revision or version, platform, relevant settings, expected
behavior and impact. Describe what you saw with the smallest example you can
share safely. Use a test installation you control. Leave out real player data,
passwords, tokens, recovery keys and full logs.

## Supported versions and follow-up

Atoll is pre-alpha. The current `main` branch is the only supported version.
There are no maintained release branches or backports.

One maintainer reviews reports and may ask for more information in the
[private advisory](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/report-privately).
There is no guaranteed response or fix time. For a confirmed issue, the goal
is to coordinate a fix or workaround and agree on disclosure before publishing
details. Please mention any disclosure deadline and how you want to be credited.
