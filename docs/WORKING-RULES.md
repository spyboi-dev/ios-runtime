# Working rules (2026-12-06, after the silike correction)

These rules exist because weeks of milestone rounds produced test counts without wired app behavior, a Wave 2 agent stalled 3.5 days unchecked, and a no-profit option was presented as a real choice. Each rule is checkable.

1. App proof is the finish line. Work counts as done only when an app or fixture runs end to end through the real launch path (bind, execute, window, interaction, computed result). Crate tests are supporting evidence, never the headline.
2. No unwired rounds. New framework behavior must land wired into the launch path or the guest-dylib path in the same unit of work. A round that only deepens a crate does not start.
3. Recommendation first. When options exist, state the pick and the reason first. Offer a choice only when the trade-off is real; never present a no-profit path as an equal option.
4. Agent heartbeat. On every report cycle, check each running agent's last file activity. An agent with no file writes for over a day is flagged in the report and closed or redirected the same day.
5. Reports carry three things: registry % with delta, the app evidence behind it (exact log lines, frames, counts), and the next gate. Percentages without app evidence are labeled unverified.
6. Own misses in the open. When a root cause or claim turns out wrong, say so in the next message, retract what depended on it, and state the corrected number or plan.
