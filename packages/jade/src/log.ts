// Progress lines for `log: true`.

import type { Action, JadeEvent, Report } from "./engine.js";

const MARKS = { planned: "~", done: "✓", failed: "✗", unchanged: " " } as const;

function describe(action: Action): string {
    const changes = (action.changes ?? []).map((c) =>
        c.from === undefined ? `${c.key}: ${c.to ?? ""}` : `${c.key}: ${c.from} → ${c.to ?? "(removed)"}`,
    );
    const details = [...(action.notes ?? []), ...changes].join(", ") || action.op;
    const output = action.output?.replace(/^/gm, "    ");
    return `${MARKS[action.status]} ${action.resource}: ${details}${output ? `\n${output}` : ""}`;
}

/** Print one event. What did not change is left out. */
export function logEvent(event: JadeEvent, target?: string): void {
    const prefix = target ? `[${target}] ` : "";
    switch (event.type) {
        case "action":
            if (event.action.status !== "unchanged") console.log(prefix + describe(event.action));
            break;
        case "warning":
            console.warn(`${prefix}! ${event.message}`);
            break;
        case "info":
            console.log(`${prefix}  ${event.message}`);
            break;
        default:
            break;
    }
}

/** Print a finished run that had nothing to do, so it does not look like nothing happened. */
export function logReport(report: Report, target?: string): void {
    if (!report.changed) console.log(`${target ? `[${target}] ` : ""}✓ nothing to change`);
}
