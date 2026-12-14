import * as React from "react";
import type { ComponentAnnotations, StoryAnnotations, WebRenderer } from "storybook/internal/types";
import { ThemeToggle } from "./ThemeToggle";
import { applyTheme, getSystemPreferredTheme, type ThemeChoice } from "../tokens/themes";

const meta: ComponentAnnotations<WebRenderer> = {
  title: "Design System/Theme toggle",
  parameters: { layout: "centered" },
};

export default meta;

type Story = StoryAnnotations<WebRenderer>;

function Demo(): React.ReactElement {
  const [choice, setChoice] = React.useState<ThemeChoice>("glass-dark");
  const theme = choice === "system" ? getSystemPreferredTheme() : choice;

  React.useEffect(() => {
    if (choice !== "system") {
      applyTheme(choice);
    }
  }, [choice]);

  return (
    <div style={{ display: "flex", alignItems: "flex-end", minHeight: "16rem" }}>
      <ThemeToggle theme={theme} choice={choice} onChoice={setChoice} />
    </div>
  );
}

/** Click the moon or sun to swap the family. The chevron lists every theme, including System. */
export const Toggle: Story = {
  render: () => <Demo />,
};
