import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import {
  GlassDialog,
  GlassDialogContent,
  GlassDialogTitle,
} from "@/components/glassyui/glass-dialog";
import type { BotRecord } from "../../api/types";
import { Banner, Button, Input, Switch, Textarea } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";

const MAX_NAME = 128;

function describe(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export interface NewSkillDialogProps {
  readonly bot: BotRecord;
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  /** Called after the skill is saved, so the page can load it. */
  readonly onSaved: () => void;
}

/** Write a skill: a name, what it is for, and the steps to follow. It saves to the library, and
 *  can be allowed for this bot straight away. Beside the form is what the bot will be given. */
export function NewSkillDialog({
  bot,
  open,
  onOpenChange,
  onSaved,
}: NewSkillDialogProps): React.ReactElement {
  const { api } = useUgglaApp();
  const intl = useIntl();
  const [name, setName] = React.useState("");
  const [about, setAbout] = React.useState("");
  const [steps, setSteps] = React.useState("");
  const [allow, setAllow] = React.useState(true);
  const [saving, setSaving] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);

  React.useEffect(() => {
    if (open) {
      setName("");
      setAbout("");
      setSteps("");
      setAllow(true);
      setError(null);
    }
  }, [open]);

  const cleanName = name.trim();
  const canSave = cleanName !== "" && cleanName.length <= MAX_NAME && steps.trim() !== "";

  const save = (): void => {
    setSaving(true);
    setError(null);
    api
      .publishSkill({
        manifest: {
          name: cleanName,
          version_label: "1.0",
          description: about.trim(),
          declared_permissions: {},
        },
        instructions: steps.trim(),
      })
      .then((saved) => (allow ? api.allowBotSkill(bot.id, saved.skill_id, saved.version_id) : null))
      .then(() => {
        setSaving(false);
        onSaved();
        onOpenChange(false);
      })
      .catch((err: unknown) => {
        setSaving(false);
        setError(describe(err));
      });
  };

  const preview = [cleanName, about.trim(), "", steps.trim()]
    .filter((line, i) => line !== "" || i === 2)
    .join("\n")
    .trim();

  return (
    <GlassDialog open={open} onOpenChange={onOpenChange}>
      <GlassDialogContent
        className="ui-dialog-content bot-dialog"
        aria-describedby={undefined}
        closeLabel={intl.formatMessage({ id: "common.close", defaultMessage: "Close" })}
      >
        <GlassDialogTitle className="ui-dialog-title">
          <FormattedMessage id="skills.newTitle" defaultMessage="New skill" />
        </GlassDialogTitle>
        <p className="ui-field__hint">
          <FormattedMessage
            id="skills.newHint"
            defaultMessage="A skill is know-how the bot follows when it fits. It never gives the bot new tools or secrets."
          />
        </p>
        {error !== null ? (
          <Banner variant="danger" role="alert">
            {error}
          </Banner>
        ) : null}
        <div className="skill-form">
          <div className="skill-form__fields">
            <Input
              label={intl.formatMessage({ id: "skills.fieldName", defaultMessage: "Name" })}
              value={name}
              maxLength={MAX_NAME}
              required
              onChange={(event) => {
                setName(event.target.value);
              }}
            />
            <Input
              label={intl.formatMessage({
                id: "skills.fieldAbout",
                defaultMessage: "When to use it",
              })}
              hint={intl.formatMessage({
                id: "skills.fieldAboutHint",
                defaultMessage: "One line the bot reads to decide if this skill fits.",
              })}
              value={about}
              onChange={(event) => {
                setAbout(event.target.value);
              }}
            />
            <Textarea
              label={intl.formatMessage({ id: "skills.fieldSteps", defaultMessage: "Steps" })}
              rows={8}
              required
              value={steps}
              onChange={(event) => {
                setSteps(event.target.value);
              }}
            />
            <Switch
              label={intl.formatMessage(
                { id: "skills.allowNow", defaultMessage: "Allow for {botName} now" },
                { botName: bot.name },
              )}
              checked={allow}
              onCheckedChange={setAllow}
            />
          </div>
          <div className="stack">
            <h3 className="ui-field__label">
              <FormattedMessage
                id="skills.previewTitle"
                defaultMessage="What {botName} will see"
                values={{ botName: bot.name }}
              />
            </h3>
            <pre className="skill-preview" data-testid="skill-preview">
              {preview === "" ? (
                <FormattedMessage
                  id="skills.previewEmpty"
                  defaultMessage="Write the name and steps to see them here."
                />
              ) : (
                preview
              )}
            </pre>
          </div>
        </div>
        <div className="ui-dialog-footer">
          <Button
            variant="ghost"
            onClick={() => {
              onOpenChange(false);
            }}
          >
            <FormattedMessage id="common.cancel" defaultMessage="Cancel" />
          </Button>
          <Button disabled={!canSave || saving} onClick={save}>
            <FormattedMessage id="skills.save" defaultMessage="Save skill" />
          </Button>
        </div>
      </GlassDialogContent>
    </GlassDialog>
  );
}
