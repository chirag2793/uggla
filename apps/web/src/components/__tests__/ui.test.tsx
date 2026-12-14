import * as React from "react";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { IntlProvider } from "react-intl";
import { describe, expect, it, vi } from "vitest";
import {
  DEFAULT_THEME,
  THEMES,
  applyTheme,
  getAppliedTheme,
  isThemeName,
} from "../../tokens/themes";
import {
  Badge,
  Banner,
  Button,
  Card,
  ConfirmDialog,
  Input,
  PolicyLockIndicator,
  Select,
  SkipLink,
  Switch,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Textarea,
  Tooltip,
  TooltipProvider,
  type EnterprisePolicyLock,
} from "../ui";

function renderWithIntl(ui: React.ReactElement): ReturnType<typeof render> {
  return render(
    <IntlProvider locale="en" defaultLocale="en" timeZone="UTC">
      {ui}
    </IntlProvider>,
  );
}

const SAMPLE_LOCK: EnterprisePolicyLock = {
  policyId: "policy-123",
  policyName: "Org.Approvals.RequireMfa",
  reason: "Disabled by enterprise policy until MFA is verified.",
};

describe("themes", () => {
  it("applies the legacy and the glass themes on the root element", () => {
    expect(THEMES).toEqual(["light", "dark", "high-contrast", "glass-light", "glass-dark"]);
    expect(isThemeName("high-contrast")).toBe(true);
    expect(isThemeName("unknown")).toBe(false);

    const el = document.createElement("html");
    expect(getAppliedTheme(el)).toBe(DEFAULT_THEME);

    for (const theme of THEMES) {
      applyTheme(theme, el);
      expect(el.getAttribute("data-theme")).toBe(theme);
      expect(getAppliedTheme(el)).toBe(theme);
    }
  });
});

describe("UI primitives", () => {
  it("renders all primitives without axe accessibility violations", async () => {
    const { container } = renderWithIntl(
      <TooltipProvider>
        <div>
          <SkipLink />
          <main id="main-content" className="stack">
            <Card
              title="Bot settings"
              description="Configure assistant behavior and security controls."
              footer={<Button variant="primary">Save changes</Button>}
            >
              <div className="stack">
                <div className="cluster">
                  <Button variant="primary">Primary</Button>
                  <Button variant="secondary">Secondary</Button>
                  <Button variant="danger">Danger</Button>
                  <Button variant="ghost">Ghost</Button>
                  <Button asChild variant="secondary">
                    <a href="#details">As link</a>
                  </Button>
                  <Tooltip content="Helpful tooltip">
                    <Button variant="ghost">With tooltip</Button>
                  </Tooltip>
                </div>

                <div className="cluster">
                  <Badge variant="neutral">Neutral</Badge>
                  <Badge variant="info">Info</Badge>
                  <Badge variant="warning">Warning</Badge>
                  <Badge variant="danger">Danger</Badge>
                  <Badge variant="success">Success</Badge>
                  <Badge variant="taint">Tainted</Badge>
                </div>

                <Banner variant="info" title="Heads up">
                  Connected to local workspace.
                </Banner>
                <Banner variant="warning" title="Expiring">
                  Approval request expires soon.
                </Banner>
                <Banner variant="danger" title="Blocked">
                  Action denied by policy.
                </Banner>
                <Banner variant="control" title="Control active">
                  Operator holds the interactive lease.
                </Banner>

                <Input
                  label="Bot name"
                  hint="Displayed in chat and approvals."
                  error="Name must be at least 3 characters."
                  required
                />

                <Textarea
                  label="System prompt"
                  hint="Applied at session start."
                  defaultValue="Be concise and accurate."
                />

                <Select
                  label="Approval mode"
                  hint="Controls confirmation prompts."
                  defaultValue="prompt"
                  options={[
                    { value: "prompt", label: "Prompt before risky tools" },
                    { value: "deny", label: "Deny risky tools" },
                  ]}
                />

                <Switch
                  label="Enable tool trace"
                  description="Streams redacted tool calls into the timeline."
                  defaultChecked
                />

                <Tabs defaultValue="overview">
                  <TabsList aria-label="Bot sections">
                    <TabsTrigger value="overview">Overview</TabsTrigger>
                    <TabsTrigger value="policy">Policy</TabsTrigger>
                  </TabsList>
                  <TabsContent value="overview">Overview content</TabsContent>
                  <TabsContent value="policy">Policy content</TabsContent>
                </Tabs>
              </div>
            </Card>
          </main>
        </div>
      </TooltipProvider>,
    );

    const results = await axe.run(container);
    expect(results.violations).toEqual([]);
  });

  it("wires Input and Textarea aria-describedby to hint and error elements", () => {
    renderWithIntl(
      <div>
        <Input
          id="api-name"
          label="Token name"
          hint="Use alphanumeric characters."
          error="Token name is required."
        />
        <Textarea
          id="notes"
          label="Audit notes"
          hint="Optional context."
          error="Notes exceed limit."
        />
      </div>,
    );

    const input = screen.getByLabelText("Token name");
    expect(input).toHaveAttribute("aria-invalid", "true");
    const inputDescribedBy = input.getAttribute("aria-describedby");
    expect(inputDescribedBy).toContain("api-name-hint");
    expect(inputDescribedBy).toContain("api-name-error");
    expect(screen.getByText("Use alphanumeric characters.")).toHaveAttribute("id", "api-name-hint");
    expect(screen.getByText("Token name is required.")).toHaveAttribute("id", "api-name-error");

    const textarea = screen.getByLabelText("Audit notes");
    expect(textarea).toHaveAttribute("aria-invalid", "true");
    const textareaDescribedBy = textarea.getAttribute("aria-describedby");
    expect(textareaDescribedBy).toContain("notes-hint");
    expect(textareaDescribedBy).toContain("notes-error");
  });

  it("supports aria-disabled on Button and prevents clicks", async () => {
    const user = userEvent.setup();
    const onClick = vi.fn();

    renderWithIntl(
      <Button aria-disabled="true" onClick={onClick}>
        Locked action
      </Button>,
    );

    const button = screen.getByRole("button", { name: "Locked action" });
    expect(button).toHaveAttribute("aria-disabled", "true");
    await user.click(button);
    expect(onClick).not.toHaveBeenCalled();
  });

  it("renders PolicyLockIndicator and disables policy-locked controls", async () => {
    const user = userEvent.setup();
    const onCheckedChange = vi.fn();

    const { container } = renderWithIntl(
      <div>
        <PolicyLockIndicator lock={SAMPLE_LOCK} />
        <Switch
          label="Bypass approval"
          checked={false}
          onCheckedChange={onCheckedChange}
          policyLock={SAMPLE_LOCK}
        />
        <Button policyLock={SAMPLE_LOCK}>Force approve</Button>
      </div>,
    );

    expect(
      screen.getAllByText(/Locked by policy: Org\.Approvals\.RequireMfa/i).length,
    ).toBeGreaterThanOrEqual(1);
    expect(
      screen.getAllByText(/Disabled by enterprise policy until MFA is verified\./i).length,
    ).toBeGreaterThanOrEqual(1);

    const lockedSwitch = screen.getByRole("switch", { name: "Bypass approval" });
    expect(lockedSwitch).toBeDisabled();
    await user.click(lockedSwitch);
    expect(onCheckedChange).not.toHaveBeenCalled();

    const lockedButton = screen.getByRole("button", { name: "Force approve" });
    expect(lockedButton).toBeDisabled();

    const results = await axe.run(container);
    expect(results.violations).toEqual([]);
  });

  it("opens, confirms, and Esc-closes ConfirmDialog with zero axe violations", async () => {
    const user = userEvent.setup();
    const onConfirm = vi.fn();

    function DialogHarness(): React.ReactElement {
      const [open, setOpen] = React.useState(false);
      return (
        <main>
          <ConfirmDialog
            open={open}
            onOpenChange={setOpen}
            title="Delete bot?"
            description="This permanently removes the bot configuration."
            confirmLabel="Delete bot"
            cancelLabel="Keep bot"
            confirmVariant="danger"
            onConfirm={() => {
              onConfirm();
              setOpen(false);
            }}
            trigger={<Button variant="danger">Delete</Button>}
          />
        </main>
      );
    }

    renderWithIntl(<DialogHarness />);

    await user.click(screen.getByRole("button", { name: "Delete" }));

    const dialog = await screen.findByRole("dialog");
    expect(dialog).toBeVisible();
    expect(screen.getByText("Delete bot?")).toBeInTheDocument();

    const openAxeResults = await axe.run(document.body);
    expect(openAxeResults.violations).toEqual([]);

    await user.keyboard("{Escape}");
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    await user.click(screen.getByRole("button", { name: "Delete" }));
    await screen.findByRole("dialog");
    await user.click(screen.getByRole("button", { name: "Delete bot" }));
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it("supports keyboard navigation between Tabs", async () => {
    const user = userEvent.setup();

    renderWithIntl(
      <Tabs defaultValue="first">
        <TabsList aria-label="Sample tabs">
          <TabsTrigger value="first">First</TabsTrigger>
          <TabsTrigger value="second">Second</TabsTrigger>
        </TabsList>
        <TabsContent value="first">First panel</TabsContent>
        <TabsContent value="second">Second panel</TabsContent>
      </Tabs>,
    );

    const firstTab = screen.getByRole("tab", { name: "First" });
    await user.click(firstTab);
    await user.keyboard("{ArrowRight}");

    expect(screen.getByRole("tab", { name: "Second" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByText("Second panel")).toBeVisible();
  });
});
