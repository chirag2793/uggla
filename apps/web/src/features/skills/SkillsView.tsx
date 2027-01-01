import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import type {
  BotRecord,
  BotSkill,
  SkillChange,
  SkillProposal,
  SkillSummary,
} from "../../api/types";
import { Sparkles } from "lucide-react";
import { EmptyState } from "../../components/EmptyState";
import { Badge, Banner, Button, Input, Skeleton, Switch } from "../../components/ui";
import { PageHeader } from "../../components/PageHeader";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";
import { BotPicker } from "../memory/BotPicker";
import { LearningSwitch } from "./LearningSwitch";
import { NewSkillDialog } from "./NewSkillDialog";

function describe(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

interface Loaded {
  readonly library: readonly SkillSummary[];
  readonly allowed: readonly BotSkill[];
  readonly proposals: readonly SkillProposal[];
}

/** Why the bot suggests this, and what it changes in the skill it already has. */
function SkillChangeNote({ change }: { readonly change: SkillChange }): React.ReactElement {
  return (
    <div className="stack">
      {change.why !== null ? <p className="work-card__body">{change.why}</p> : null}
      {change.base_version === null ? null : (
        <>
          <p>
            <FormattedMessage
              id="skills.changeOf"
              defaultMessage="Changes version {n}. Lines out: {removed}. Lines in: {added}."
              values={{
                n: change.base_version,
                removed: change.removed.length,
                added: change.added.length,
              }}
            />
          </p>
          <pre className="skills__steps" data-testid="skill-diff">
            {[...change.removed.map((l) => `- ${l}`), ...change.added.map((l) => `+ ${l}`)].join(
              "\n",
            )}
          </pre>
        </>
      )}
    </div>
  );
}

/** The skills a bot can use, the library they come from, and the ones a bot learned by being
 *  shown a task, which only take effect once a person approves them. */
export function SkillsView({
  bot: fixedBot,
}: {
  /** Set when the view sits inside one bot's own panel: that bot is used and no picker shows. */
  readonly bot?: BotRecord | undefined;
} = {}): React.ReactElement {
  const { api, timeZone } = useUgglaApp();
  const intl = useIntl();
  const [picked, setPicked] = React.useState<BotRecord | null>(null);
  const bot = fixedBot ?? picked;
  const [loaded, setLoaded] = React.useState<Loaded | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [reload, setReload] = React.useState(0);
  const [creating, setCreating] = React.useState(false);
  const [onlyAllowed, setOnlyAllowed] = React.useState(false);
  const [query, setQuery] = React.useState("");

  const botId = bot?.id ?? null;
  React.useEffect(() => {
    if (botId === null) {
      return;
    }
    let stopped = false;
    Promise.all([api.listSkills(), api.listBotSkills(botId), api.listSkillProposals()])
      .then(([library, allowed, proposals]) => {
        if (!stopped) {
          setLoaded({ library, allowed, proposals: proposals.filter((p) => p.bot_id === botId) });
          setError(null);
        }
      })
      .catch((err: unknown) => {
        if (!stopped) {
          setError(describe(err));
        }
      });
    return () => {
      stopped = true;
    };
  }, [api, botId, reload]);

  const act = (work: Promise<unknown>): void => {
    work
      .then(() => {
        setReload((n) => n + 1);
      })
      .catch((err: unknown) => {
        setError(describe(err));
      });
  };

  const allowedIds = new Set((loaded?.allowed ?? []).map((a) => a.skill_id));
  const needle = query.trim().toLowerCase();
  const shown = (loaded?.library ?? []).filter(
    (skill) =>
      (!onlyAllowed || allowedIds.has(skill.id)) &&
      (needle === "" || skill.name.toLowerCase().includes(needle)),
  );

  const card = (skill: SkillSummary, botName: string, botId: string): React.ReactElement => {
    const latest = [...skill.versions].sort((a, b) => b.version - a.version)[0];
    const pinned = (loaded?.allowed ?? []).find((a) => a.skill_id === skill.id);
    const pinnedVersion = skill.versions.find((v) => v.id === pinned?.version_id);
    const isOn = pinned !== undefined;
    const behind = isOn && latest !== undefined && pinnedVersion?.id !== latest.id;
    return (
      <li key={skill.id}>
        <article className="work-card">
          <h3 className="work-card__title">{skill.name}</h3>
          <div className="work-card__meta">
            {latest !== undefined ? (
              <span>
                {pinnedVersion !== undefined
                  ? intl.formatMessage(
                      { id: "skills.pinned", defaultMessage: "Version {n}" },
                      { n: pinnedVersion.version },
                    )
                  : intl.formatMessage(
                      { id: "skills.latest", defaultMessage: "Latest: version {n}" },
                      { n: latest.version },
                    )}
              </span>
            ) : null}
            <span aria-hidden="true">·</span>
            <span>
              {intl.formatMessage(
                {
                  id: "skills.versions",
                  defaultMessage: "{count, plural, one {# version} other {# versions}}",
                },
                { count: skill.versions.length },
              )}
            </span>
          </div>
          <div className="work-card__actions">
            <Switch
              hideLabel
              label={intl.formatMessage(
                { id: "skills.allowSwitch", defaultMessage: "Allow {skill} for {botName}" },
                { skill: skill.name, botName },
              )}
              checked={isOn}
              onCheckedChange={(on) => {
                if (on && latest !== undefined) {
                  act(api.allowBotSkill(botId, skill.id, latest.id));
                } else if (!on) {
                  act(api.revokeBotSkill(botId, skill.id));
                }
              }}
            />
            <span aria-hidden="true">
              {isOn ? (
                <FormattedMessage
                  id="skills.onFor"
                  defaultMessage="On for {botName}"
                  values={{ botName }}
                />
              ) : (
                <FormattedMessage id="skills.off" defaultMessage="Off" />
              )}
            </span>
            {behind ? (
              <Button
                size="sm"
                variant="secondary"
                onClick={() => {
                  act(api.allowBotSkill(botId, skill.id, latest.id));
                }}
              >
                <FormattedMessage
                  id="skills.update"
                  defaultMessage="Use latest version (v{n})"
                  values={{ n: latest.version }}
                />
              </Button>
            ) : null}
          </div>
        </article>
      </li>
    );
  };

  return (
    <section className="work-page" aria-labelledby="skills-title">
      <PageHeader
        titleId="skills-title"
        level={fixedBot ? 3 : 2}
        hideTitle={fixedBot === undefined}
        title={<FormattedMessage id="skills.title" defaultMessage="Skills" />}
        description={
          <FormattedMessage
            id="skills.description"
            defaultMessage="Reusable know-how a bot can follow. A skill never gives a bot new tools or secrets, and a new version only applies when you choose it."
          />
        }
        actions={
          <div className="work-page__tools">
            {fixedBot ? null : (
              <BotPicker
                selectedId={botId}
                onSelect={(next) => {
                  setLoaded(null);
                  setPicked(next);
                }}
              />
            )}
            {bot !== null ? (
              <Button
                onClick={() => {
                  setCreating(true);
                }}
              >
                <FormattedMessage id="skills.new" defaultMessage="New skill" />
              </Button>
            ) : null}
          </div>
        }
      />
      {error !== null ? (
        <Banner
          variant="danger"
          role="alert"
          title={intl.formatMessage({
            id: "error.genericTitle",
            defaultMessage: "Something went wrong",
          })}
          actions={
            <Button
              variant="secondary"
              size="sm"
              onClick={() => {
                setError(null);
                setReload((n) => n + 1);
              }}
            >
              <FormattedMessage id="error.retry" defaultMessage="Retry" />
            </Button>
          }
        >
          {error}
        </Banner>
      ) : null}
      {bot !== null && loaded === null && error === null ? (
        <div className="stack" role="status">
          <span className="sr-only">
            <FormattedMessage id="common.loading" defaultMessage="Loading..." />
          </span>
          <Skeleton height="4.5rem" />
          <Skeleton height="4.5rem" />
          <Skeleton height="4.5rem" />
        </div>
      ) : null}
      {bot !== null && loaded !== null ? (
        <>
          <LearningSwitch bot={bot} />
          {loaded.proposals.length > 0 ? (
            <section className="work-page__section" aria-label="Learned">
              <div className="work-section-head">
                <h2>
                  <FormattedMessage
                    id="skills.proposalsTitle"
                    defaultMessage="Learned, needs your approval"
                  />
                </h2>
                <Badge variant="warning">{loaded.proposals.length}</Badge>
              </div>
              <ul className="card-grid">
                {loaded.proposals.map((p) => (
                  <li key={p.id}>
                    <article className="work-card work-card--pending">
                      <h3 className="work-card__title">{p.bundle?.manifest?.name ?? p.kind}</h3>
                      {p.bundle?.manifest?.description ? (
                        <p className="work-card__body">{p.bundle.manifest.description}</p>
                      ) : null}
                      {p.change ? <SkillChangeNote change={p.change} /> : null}
                      {p.bundle?.instructions ? (
                        <pre className="skills__steps">{p.bundle.instructions}</pre>
                      ) : null}
                      <div className="work-card__meta">
                        <span>{formatExplicitTimestamp(p.created_at, timeZone)}</span>
                        {p.tainted ? (
                          <Badge variant="taint">
                            <FormattedMessage
                              id="skills.tainted"
                              defaultMessage="Recorded from page content, review the steps"
                            />
                          </Badge>
                        ) : null}
                      </div>
                      <div className="work-card__actions">
                        <Button
                          size="sm"
                          onClick={() => {
                            act(api.decideSkillProposal(p.id, true));
                          }}
                        >
                          <FormattedMessage id="skills.approve" defaultMessage="Approve" />
                        </Button>
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => {
                            act(api.decideSkillProposal(p.id, false));
                          }}
                        >
                          <FormattedMessage id="skills.reject" defaultMessage="Reject" />
                        </Button>
                      </div>
                    </article>
                  </li>
                ))}
              </ul>
            </section>
          ) : null}
          {loaded.library.length === 0 ? (
            <EmptyState
              bot={bot}
              icon={Sparkles}
              title={intl.formatMessage({
                id: "skills.emptyTitle",
                defaultMessage: "No skills yet",
              })}
              action={
                <Button
                  onClick={() => {
                    setCreating(true);
                  }}
                >
                  <FormattedMessage id="skills.new" defaultMessage="New skill" />
                </Button>
              }
            >
              <FormattedMessage
                id="skills.emptyText"
                defaultMessage="A skill is a set of steps {botName} follows when it fits, like how you write a weekly report. Write one, and turn it on for {botName}."
                values={{ botName: bot.name }}
              />
            </EmptyState>
          ) : (
            <section className="work-page__section" aria-label="Library">
              <div className="work-section-head">
                <h2>
                  <FormattedMessage id="skills.title" defaultMessage="Skills" />
                </h2>
                <Badge variant="neutral">{shown.length}</Badge>
              </div>
              <div className="work-page__tools">
                <ul className="chip-row" aria-label="Filter">
                  <li>
                    <button
                      type="button"
                      className="chip"
                      aria-pressed={!onlyAllowed}
                      onClick={() => {
                        setOnlyAllowed(false);
                      }}
                    >
                      <FormattedMessage id="skills.filterAll" defaultMessage="All skills" />
                    </button>
                  </li>
                  <li>
                    <button
                      type="button"
                      className="chip"
                      aria-pressed={onlyAllowed}
                      onClick={() => {
                        setOnlyAllowed(true);
                      }}
                    >
                      <FormattedMessage
                        id="skills.filterOn"
                        defaultMessage="On for {botName} ({count})"
                        values={{ botName: bot.name, count: allowedIds.size }}
                      />
                    </button>
                  </li>
                </ul>
                {loaded.library.length >= 6 ? (
                  <Input
                    className="work-search"
                    type="search"
                    hideLabel
                    label={intl.formatMessage({
                      id: "skills.search",
                      defaultMessage: "Search skills",
                    })}
                    placeholder={intl.formatMessage({
                      id: "skills.searchPlaceholder",
                      defaultMessage: "Search skills",
                    })}
                    value={query}
                    onChange={(event) => {
                      setQuery(event.target.value);
                    }}
                  />
                ) : null}
              </div>
              {shown.length === 0 ? (
                <p>
                  <FormattedMessage
                    id="skills.noMatch"
                    defaultMessage="No skills match. Try All skills."
                  />
                </p>
              ) : (
                <ul className="card-grid">{shown.map((skill) => card(skill, bot.name, bot.id))}</ul>
              )}
            </section>
          )}
          <NewSkillDialog
            bot={bot}
            open={creating}
            onOpenChange={setCreating}
            onSaved={() => {
              setReload((n) => n + 1);
            }}
          />
        </>
      ) : null}
    </section>
  );
}
