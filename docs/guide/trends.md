# See when people play

**Trends** shows when people play, how long they wait and which games they
like. You need the role **Support**, **Moderator**, **Auditor**,
**Administrator** or **Owner** in the network. If Studio asks for a network, see
[If Studio asks for a network](invite-helpers.md#your-role-is-for-one-network).

1. In Studio, open **Home**, then **Trends**.
2. Choose 24 hours, 7 days, 30 days or 90 days.
3. To see one server, choose it in the menu with the three dots.
4. Choose **Show the numbers** for a table.

With 24 hours you see the time of your computer. In the longer views a day runs
from midnight to midnight UTC. The last point is the hour or day that is still
running.

Atoll counts from the day it first ran with this page, or from the day you
created the network. The page says when counting began. It never shows more than
90 days.

- A player who changes servers counts once.
- The number of different players is an estimate.
- Waiting times are rounded up.
- "No sample" means that nothing was measured.

**How the team is doing** shows how fast support answers. **Owner**,
**Administrator** and **Auditor** also see repeated reports, reversed decisions
and how appeals ended.

If [Tern](../architecture/ai.md) is set up, you can ask it about these figures.
Open Tern on this page and choose **Add activity** or **Add oversight**. Read
the text before you choose **Send**. Only what you send goes to the provider.

Programs read the same figures with `insights.activity`, `insights.oversight`
and `insights.cases`.
[Dashboards](../architecture/moderation-integrations.md#dashboards) explains how
Atoll counts.
