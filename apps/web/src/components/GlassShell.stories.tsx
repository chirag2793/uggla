import type { ReactElement } from "react";
import type { ComponentAnnotations, StoryAnnotations, WebRenderer } from "storybook/internal/types";
import { Check, Monitor } from "lucide-react";
import { GlassAvatarGroup } from "@/components/glassyui/glass-avatar";
import { Badge, Button, Card, Switch } from "./ui";
import { BotAvatar } from "../features/chat/BotAvatar";

/**
 * The glass shell, in the shapes the app uses: a frosted sidebar, a chat with an approval, and
 * the bot's computer. The theme toolbar switches light and dark; these two stories open on the
 * glass themes.
 */
const meta: ComponentAnnotations<WebRenderer> = {
  title: "Design System/Glass shell",
  parameters: { layout: "fullscreen" },
};

export default meta;

type Story = StoryAnnotations<WebRenderer>;

function ShellPreview(): ReactElement {
  return (
    <div
      className="app-shell"
      style={{ minHeight: "100dvh", gridTemplateColumns: "16rem minmax(0, 1fr) 18rem" }}
    >
      <aside className="app-nav">
        <div className="app-nav__brand">
          <span className="app-nav__logo">Uggla</span>
        </div>
        <div className="side-actions">
          <button type="button" className="side-action">
            New chat
          </button>
        </div>
        <p className="side-section">Your bots</p>
        <ul className="side-list">
          <li>
            <button type="button" className="side-chat" aria-current="true">
              <BotAvatar name="Research" size={28} mood="working" />
              <span>Research</span>
            </button>
          </li>
          <li>
            <button type="button" className="side-chat">
              <BotAvatar name="Ops" size={28} />
              <span>Ops</span>
            </button>
          </li>
        </ul>
        <ul className="app-nav__list">
          <li>
            <a className="app-nav__link" href="#skills" aria-current="page">
              Skills
            </a>
          </li>
          <li>
            <a className="app-nav__link" href="#routines">
              Routines
            </a>
          </li>
        </ul>
      </aside>
      <div className="app-content app-content--chat">
        <div className="chat" data-computer="closed">
          <section className="chat-main" aria-label="Chat">
            <header className="chat-head">
              <div className="chat-head__title">
                <GlassAvatarGroup className="chat-head__avatars" size="xs" aria-label="Research">
                  <BotAvatar name="Research" size={28} mood="working" />
                </GlassAvatarGroup>
                <h1>Research</h1>
                <Badge variant="warning">Waiting for approval</Badge>
              </div>
            </header>
            <div className="chat-day">Today</div>
            <article className="turn turn--user">
              <div className="turn__body">
                Can you put together this week&apos;s competitor report?
              </div>
            </article>
            <article className="turn turn--assistant">
              <BotAvatar name="Research" size={28} mood="needs-approval" />
              <div className="turn__main">
                <div className="turn__card">
                  <p>The draft is ready. Nothing is sent until you approve.</p>
                  <p>
                    <Check size={14} aria-hidden="true" /> Checked the public pricing pages
                  </p>
                </div>
              </div>
            </article>
            <Card className="chat-approval">
              <Badge variant="warning">Approval needed</Badge>
              <h2 className="ui-card__title">Send the weekly report to the team?</h2>
              <p className="ui-card__description">
                Posts the report with a short summary. Nothing leaves until you approve.
              </p>
              <div className="cluster">
                <Button variant="primary">Approve</Button>
                <Button variant="secondary">Deny</Button>
              </div>
            </Card>
          </section>
        </div>
      </div>
      <aside className="chat-computer" aria-label="Research's computer">
        <header className="cluster">
          <Monitor size={16} aria-hidden="true" />
          <strong>Research&apos;s computer</strong>
          <Badge variant="danger">Live</Badge>
        </header>
        <Card>
          <h2 className="ui-card__title">Weekly competitor report</h2>
          <p className="ui-card__description">Draft, not sent.</p>
        </Card>
        <div className="stack">
          <Switch label="Weekly report" defaultChecked />
          <Switch label="Pricing watch" />
        </div>
      </aside>
    </div>
  );
}

export const GlassLight: Story = {
  globals: { theme: "glass-light" },
  render: () => <ShellPreview />,
};

export const GlassDark: Story = {
  globals: { theme: "glass-dark" },
  render: () => <ShellPreview />,
};
