import * as React from "react";
import type { BotRole } from "../../api/client";
import type { LabelledBudgetView } from "../../api/types";
import { Banner, Button, Input, Textarea } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";
import { BlockedSites } from "../liveview/BlockedSites";

/** How much of a cap is used, and what that means: fine, warn at 80%, paused at 100%. */
export function budgetLevel(spent: number, cap: number): "ok" | "warning" | "paused" {
  if (cap <= 0) return "ok";
  const used = spent / cap;
  if (used >= 1) return "paused";
  if (used >= 0.8) return "warning";
  return "ok";
}

export function BudgetLevelBanner({
  budget,
}: {
  readonly budget: Pick<LabelledBudgetView, "spent_micro_eur" | "cap_micro_eur">;
}): React.ReactElement | null {
  const level = budgetLevel(budget.spent_micro_eur, budget.cap_micro_eur);
  const pct = Math.round((budget.spent_micro_eur / Math.max(1, budget.cap_micro_eur)) * 100);
  if (level === "ok") return null;
  return level === "paused" ? (
    <Banner variant="danger" role="alert">
      Paused: {pct}% of the cap is used. New runs stop until the cap is raised or the month resets.
    </Banner>
  ) : (
    <Banner variant="warning" role="status">
      {pct}% of the monthly cap is used. The bot pauses at 100%.
    </Banner>
  );
}

/** The bot as a coworker: its role, its monthly budget cap and which sites it may reach. */
export function CoworkerTab({ botId }: { readonly botId: string }): React.ReactElement {
  const { api } = useUgglaApp();
  const [role, setRole] = React.useState<BotRole>({ job: "", owns: "", escalate_to: "" });
  const [budget, setBudget] = React.useState<LabelledBudgetView | null>(null);
  const [cap, setCap] = React.useState("");
  const [status, setStatus] = React.useState<string | null>(null);

  React.useEffect(() => {
    let stopped = false;
    void Promise.all([api.getBotRole(botId), api.listBudgets()]).then(([r, budgets]) => {
      if (stopped) return;
      setRole(r);
      const own =
        budgets.find((b) => b.scope === "bot" && b.scope_id === botId && b.period === "monthly") ??
        null;
      setBudget(own);
      if (own) setCap(String(own.cap_micro_eur / 1_000_000));
    });
    return () => {
      stopped = true;
    };
  }, [api, botId]);

  const saveRole = async (): Promise<void> => {
    setRole(await api.putBotRole(botId, role));
    setStatus("Role saved. The bot reads it at the start of every run.");
  };

  const saveCap = async (): Promise<void> => {
    const eur = Number(cap);
    if (!Number.isFinite(eur) || eur < 0) {
      setStatus("Enter the cap in euros, such as 5.");
      return;
    }
    const saved = await api.upsertBudget({
      id: budget?.id ?? null,
      scope: "bot",
      scope_id: botId,
      period: "monthly",
      cap_micro_eur: Math.round(eur * 1_000_000),
      on_cap: "stop",
    });
    setBudget(saved);
    setStatus("Monthly cap saved. You get a warning at 80% and the bot pauses at 100%.");
  };

  return (
    <div className="stack" data-testid="coworker-tab">
      <section className="stack" aria-label="Role">
        <h3 style={{ margin: 0 }}>Role</h3>
        <Textarea
          label="Job description"
          rows={2}
          placeholder="Runs support triage for the web shop"
          value={role.job}
          onChange={(e) => {
            setRole({ ...role, job: e.target.value });
          }}
        />
        <Input
          label="Owns"
          placeholder="the support inbox, refund requests under 50 EUR"
          value={role.owns}
          onChange={(e) => {
            setRole({ ...role, owns: e.target.value });
          }}
        />
        <Input
          label="Escalates to"
          placeholder="Chirag, or the bot Atlas"
          value={role.escalate_to}
          onChange={(e) => {
            setRole({ ...role, escalate_to: e.target.value });
          }}
        />
        <div>
          <Button size="sm" variant="primary" onClick={() => void saveRole()}>
            Save role
          </Button>
        </div>
      </section>
      <section className="stack" aria-label="Monthly budget">
        <h3 style={{ margin: 0 }}>Monthly budget</h3>
        {budget ? (
          <p style={{ margin: 0 }} data-testid="budget-used">
            Used EUR {(budget.spent_micro_eur / 1_000_000).toFixed(2)} of EUR{" "}
            {(budget.cap_micro_eur / 1_000_000).toFixed(2)} this month.
          </p>
        ) : (
          <p style={{ margin: 0 }}>No cap yet: this bot can spend up to the organisation budget.</p>
        )}
        {budget ? <BudgetLevelBanner budget={budget} /> : null}
        <div className="cluster">
          <Input
            label="Cap (EUR per month)"
            inputMode="decimal"
            value={cap}
            onChange={(e) => {
              setCap(e.target.value);
            }}
          />
          <Button size="sm" variant="primary" onClick={() => void saveCap()}>
            Save cap
          </Button>
        </div>
      </section>
      <BlockedSites botId={botId} />
      {status ? <p role="status">{status}</p> : null}
    </div>
  );
}
