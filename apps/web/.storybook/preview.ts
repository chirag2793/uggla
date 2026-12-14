import * as React from "react";
import { IntlProvider } from "react-intl";
import type { ProjectAnnotations, WebRenderer } from "storybook/internal/types";
import "../src/styles/tailwind.css";
import "../src/tokens/index.css";
import { DEFAULT_THEME, THEMES, applyTheme, isThemeName } from "../src/tokens/themes";

const preview: ProjectAnnotations<WebRenderer> = {
  globalTypes: {
    theme: {
      description: "Global color theme for components",
      toolbar: {
        title: "Theme",
        icon: "mirror",
        items: THEMES.map((theme) => ({
          value: theme,
          title: theme,
        })),
        dynamicTitle: true,
      },
    },
  },
  initialGlobals: {
    theme: DEFAULT_THEME,
  },
  parameters: {
    a11y: {
      config: {
        rules: [
          { id: "color-contrast", enabled: true },
          { id: "label", enabled: true },
        ],
      },
      options: {
        runOnly: {
          type: "tag",
          values: ["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"],
        },
      },
    },
  },
  decorators: [
    (Story, context) => {
      const selected = context.globals["theme"];
      const theme = isThemeName(selected) ? selected : DEFAULT_THEME;
      applyTheme(theme);

      return React.createElement(
        IntlProvider,
        { locale: "en", defaultLocale: "en", timeZone: "UTC" },
        React.createElement(
          "main",
          {
            "data-theme": theme,
            style: {
              padding: "var(--space-4)",
              backgroundColor: "var(--bg-canvas)",
              color: "var(--text-primary)",
              minHeight: "100%",
            },
          },
          React.createElement(Story),
        ),
      );
    },
  ],
};

export default preview;
