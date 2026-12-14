import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import {
  GlassDialog,
  GlassDialogContent,
  GlassDialogTitle,
} from "@/components/glassyui/glass-dialog";
import { Banner, Button, Input } from "../../components/ui";
import { BotAvatar } from "./BotAvatar";
import { useWorkspace } from "./workspace";

const MIN_MEMBERS = 2;
const MAX_MEMBERS = 12;
const MAX_NAME = 80;

/** Make a group: a name and two or more bots. The first one picked leads, and the group's
 *  conversation is a chat with it. */
export function NewGroupDialog({
  open,
  onOpenChange,
  onCreated,
}: {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly onCreated?: () => void;
}): React.ReactElement {
  const intl = useIntl();
  const { bots, makeGroup, errorMessage } = useWorkspace();
  const [name, setName] = React.useState("");
  // In the order they were picked, so the first is the lead.
  const [picked, setPicked] = React.useState<readonly string[]>([]);
  const [saving, setSaving] = React.useState(false);

  React.useEffect(() => {
    if (open) {
      setName("");
      setPicked([]);
      setSaving(false);
    }
  }, [open]);

  const toggle = (id: string): void => {
    setPicked((prev) =>
      prev.includes(id)
        ? prev.filter((p) => p !== id)
        : prev.length < MAX_MEMBERS
          ? [...prev, id]
          : prev,
    );
  };
  const lead = bots.find((b) => b.id === picked[0]);
  const canCreate = name.trim() !== "" && picked.length >= MIN_MEMBERS && !saving;

  const create = (): void => {
    setSaving(true);
    void makeGroup(name.trim(), picked).then((ok) => {
      setSaving(false);
      if (ok) {
        onOpenChange(false);
        onCreated?.();
      }
    });
  };

  return (
    <GlassDialog open={open} onOpenChange={onOpenChange}>
      <GlassDialogContent
        className="ui-dialog-content bot-dialog"
        aria-describedby={undefined}
        closeLabel={intl.formatMessage({ id: "common.close", defaultMessage: "Close" })}
      >
        <GlassDialogTitle className="ui-dialog-title">
          <FormattedMessage id="groups.newTitle" defaultMessage="New group" />
        </GlassDialogTitle>
        <p className="ui-field__hint">
          <FormattedMessage
            id="groups.newHint"
            defaultMessage="Bots in a group work on one conversation. The first one you pick leads: you talk to it, and it hands work to the others. Each bot keeps its own permissions."
          />
        </p>
        {errorMessage !== null ? (
          <Banner variant="danger" role="alert">
            {errorMessage}
          </Banner>
        ) : null}
        <Input
          label={intl.formatMessage({ id: "groups.fieldName", defaultMessage: "Group name" })}
          value={name}
          maxLength={MAX_NAME}
          required
          onChange={(event) => {
            setName(event.target.value);
          }}
        />
        <fieldset className="group-pick">
          <legend className="ui-field__label">
            <FormattedMessage
              id="groups.fieldMembers"
              defaultMessage="Bots in this group ({count} of {max})"
              values={{ count: picked.length, max: MAX_MEMBERS }}
            />
          </legend>
          <ul className="group-pick__list">
            {bots.map((bot) => {
              const index = picked.indexOf(bot.id);
              return (
                <li key={bot.id}>
                  <label className="group-pick__item">
                    <input
                      type="checkbox"
                      checked={index >= 0}
                      onChange={() => {
                        toggle(bot.id);
                      }}
                    />
                    <BotAvatar name={bot.name} config={bot.config} size={24} />
                    <span>{bot.name}</span>
                    {index === 0 ? (
                      <span className="ui-badge">
                        <FormattedMessage id="groups.lead" defaultMessage="Lead" />
                      </span>
                    ) : null}
                  </label>
                </li>
              );
            })}
          </ul>
          {picked.length > 0 && picked.length < MIN_MEMBERS ? (
            <p className="ui-field__hint">
              <FormattedMessage id="groups.needTwo" defaultMessage="Pick at least two bots." />
            </p>
          ) : null}
          {lead ? (
            <p className="ui-field__hint">
              <FormattedMessage
                id="groups.leadNote"
                defaultMessage="{botName} leads this group."
                values={{ botName: lead.name }}
              />
            </p>
          ) : null}
        </fieldset>
        <div className="ui-dialog-footer">
          <Button
            variant="ghost"
            onClick={() => {
              onOpenChange(false);
            }}
          >
            <FormattedMessage id="common.cancel" defaultMessage="Cancel" />
          </Button>
          <Button disabled={!canCreate} onClick={create}>
            <FormattedMessage id="groups.create" defaultMessage="Create group" />
          </Button>
        </div>
      </GlassDialogContent>
    </GlassDialog>
  );
}
