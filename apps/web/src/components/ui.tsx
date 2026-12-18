import * as React from "react";
import { useRouter } from "@tanstack/react-router";
import { AlertTriangle, Hand, Info, Lock, ShieldAlert } from "lucide-react";
import { IntlContext, createIntl, createIntlCache, type IntlShape } from "react-intl";
import "@fontsource-variable/inter";
import "../styles/tailwind.css";
import "../tokens/index.css";
import "../styles/glass.css";
import { GlassAlert, type GlassAlertTone } from "@/components/glassyui/glass-alert";
import { GlassBadge, type GlassBadgeTone } from "@/components/glassyui/glass-badge";
import {
  GlassButton,
  type ButtonVariant as GlassButtonVariant,
} from "@/components/glassyui/glass-button";
import {
  GlassDialog,
  GlassDialogContent,
  GlassDialogDescription,
  GlassDialogTitle,
  GlassDialogTrigger,
} from "@/components/glassyui/glass-dialog";
import { GlassInput } from "@/components/glassyui/glass-input";
import { GlassPanel } from "@/components/glassyui/glass-panel";
import {
  GlassSelect,
  GlassSelectContent,
  GlassSelectItem,
  GlassSelectTrigger,
  GlassSelectValue,
} from "@/components/glassyui/glass-select";
import { GlassSkeleton } from "@/components/glassyui/glass-skeleton";
import { GlassSwitch } from "@/components/glassyui/glass-switch";
import {
  GlassTabs,
  GlassTabsContent,
  GlassTabsList,
  GlassTabsTrigger,
} from "@/components/glassyui/glass-tabs";
import { GlassTextarea } from "@/components/glassyui/glass-textarea";
import {
  GlassTooltip,
  GlassTooltipContent,
  GlassTooltipProvider,
  GlassTooltipTrigger,
} from "@/components/glassyui/glass-tooltip";

const fallbackIntlCache = createIntlCache();
const fallbackIntl = createIntl(
  { locale: "en", defaultLocale: "en", timeZone: "UTC" },
  fallbackIntlCache,
);

function useSafeIntl(): IntlShape {
  const ctx = React.useContext(
    IntlContext as unknown as React.Context<IntlShape | null | undefined>,
  );
  return ctx ?? fallbackIntl;
}

function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter((part): part is string => Boolean(part)).join(" ");
}

/**
 * Describes a server-enforced enterprise policy lock surfaced as a courtesy UI indicator.
 * Disabling controls in the UI never replaces or bypasses server-side authorization checks.
 */
export interface EnterprisePolicyLock {
  readonly policyName: string;
  readonly reason: string;
  readonly policyId?: string;
  readonly lockedBy?: string;
}

/* -------------------------------------------------------------------------- */
/* SkipLink                                                                   */
/* -------------------------------------------------------------------------- */

export interface SkipLinkProps {
  readonly href?: string;
  readonly children?: React.ReactNode;
  readonly className?: string;
}

export function SkipLink({
  href = "#main-content",
  children,
  className,
}: SkipLinkProps): React.ReactElement {
  const intl = useSafeIntl();
  const label =
    children ??
    intl.formatMessage({
      id: "ui.skipLink.label",
      defaultMessage: "Skip to main content",
    });

  return (
    <a href={href} className={cx("ui-skip-link", className)}>
      {label}
    </a>
  );
}

/* -------------------------------------------------------------------------- */
/* PolicyLockIndicator                                                        */
/* -------------------------------------------------------------------------- */

export interface PolicyLockIndicatorProps {
  readonly lock: EnterprisePolicyLock;
  readonly id?: string;
  readonly compact?: boolean;
  readonly className?: string;
}

export function PolicyLockIndicator({
  lock,
  id,
  compact = false,
  className,
}: PolicyLockIndicatorProps): React.ReactElement {
  const intl = useSafeIntl();
  const lockedLabel = intl.formatMessage(
    {
      id: "ui.policyLock.prefix",
      defaultMessage: "Locked by policy: {policyName}",
    },
    { policyName: lock.policyName },
  );

  return (
    <div
      id={id}
      role="note"
      data-policy-locked="true"
      data-policy-id={lock.policyId}
      className={cx("ui-policy-lock", className)}
    >
      <Lock size={14} className="ui-policy-lock__icon" aria-hidden="true" />
      <div>
        <span className="ui-policy-lock__policy">{lockedLabel}</span>
        {!compact && lock.reason ? (
          <span className="ui-policy-lock__reason"> — {lock.reason}</span>
        ) : null}
        {compact && lock.reason ? <span className="sr-only"> — {lock.reason}</span> : null}
      </div>
    </div>
  );
}

/*
 * The building blocks below are Glassy UI components behind Uggla's own names and props. Each
 * keeps its `ui-*` class: the opaque light, dark and high-contrast themes style those as before
 * (see tokens/components.css), and the glass themes leave them to Glassy UI.
 */

/* -------------------------------------------------------------------------- */
/* Button                                                                     */
/* -------------------------------------------------------------------------- */

export type ButtonVariant = "primary" | "secondary" | "danger" | "ghost";
export type ButtonSize = "sm" | "md" | "lg";

export interface ButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  readonly variant?: ButtonVariant;
  readonly size?: ButtonSize;
  readonly asChild?: boolean;
  readonly policyLock?: EnterprisePolicyLock;
}

const GLASS_BUTTON_VARIANT: Record<ButtonVariant, GlassButtonVariant> = {
  primary: "prominent",
  secondary: "primary",
  danger: "prominent",
  ghost: "ghost",
};

export const Button = React.forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  {
    variant = "primary",
    size = "md",
    asChild = false,
    disabled,
    policyLock,
    className,
    type = "button",
    onClick,
    "aria-disabled": ariaDisabledProp,
    children,
    ...rest
  },
  ref,
) {
  const isAriaDisabled = ariaDisabledProp === true || ariaDisabledProp === "true";
  const isDisabled = Boolean(disabled || isAriaDisabled || policyLock);

  const classes = cx(
    "ui-button",
    `ui-button--${variant}`,
    size !== "md" && `ui-button--${size}`,
    className,
  );

  const handleClick: React.MouseEventHandler<HTMLButtonElement> = (event) => {
    if (isDisabled) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    onClick?.(event);
  };

  return (
    <GlassButton
      ref={ref}
      asChild={asChild}
      variant={GLASS_BUTTON_VARIANT[variant]}
      size={size}
      data-variant={variant}
      className={classes}
      aria-disabled={isDisabled ? true : undefined}
      onClick={handleClick}
      {...(asChild ? {} : { type, disabled: Boolean(disabled || policyLock) })}
      {...rest}
    >
      {children}
    </GlassButton>
  );
});

/* -------------------------------------------------------------------------- */
/* Badge                                                                      */
/* -------------------------------------------------------------------------- */

export type BadgeVariant = "neutral" | "info" | "warning" | "danger" | "success" | "taint";

export interface BadgeProps extends React.HTMLAttributes<HTMLSpanElement> {
  readonly variant?: BadgeVariant;
  readonly children: React.ReactNode;
}

const GLASS_BADGE_TONE: Record<BadgeVariant, GlassBadgeTone> = {
  neutral: "neutral",
  info: "blue",
  warning: "orange",
  danger: "red",
  success: "green",
  taint: "purple",
};

export function Badge({
  variant = "neutral",
  className,
  children,
  ...rest
}: BadgeProps): React.ReactElement {
  return (
    <GlassBadge
      tone={GLASS_BADGE_TONE[variant]}
      data-variant={variant}
      className={cx("ui-badge", variant !== "neutral" && `ui-badge--${variant}`, className)}
      {...rest}
    >
      {variant === "taint" ? <ShieldAlert size={12} aria-hidden="true" /> : null}
      {children}
    </GlassBadge>
  );
}

/* -------------------------------------------------------------------------- */
/* Banner                                                                     */
/* -------------------------------------------------------------------------- */

export type BannerVariant = "info" | "warning" | "danger" | "control";

export interface BannerProps extends Omit<React.HTMLAttributes<HTMLDivElement>, "title"> {
  readonly variant?: BannerVariant;
  readonly role?: "status" | "alert";
  readonly title?: React.ReactNode;
  readonly actions?: React.ReactNode;
  readonly icon?: React.ReactNode;
  readonly children?: React.ReactNode;
}

function getDefaultBannerIcon(variant: BannerVariant): React.ReactElement {
  switch (variant) {
    case "warning":
      return <AlertTriangle size={18} aria-hidden="true" />;
    case "danger":
      return <ShieldAlert size={18} aria-hidden="true" />;
    case "control":
      return <Hand size={18} aria-hidden="true" />;
    case "info":
      return <Info size={18} aria-hidden="true" />;
  }
}

const GLASS_ALERT_TONE: Record<BannerVariant, GlassAlertTone> = {
  info: "info",
  warning: "warning",
  danger: "danger",
  control: "info",
};

export function Banner({
  variant = "info",
  role,
  title,
  actions,
  icon,
  className,
  children,
  ...rest
}: BannerProps): React.ReactElement {
  const resolvedRole = role ?? (variant === "danger" || variant === "warning" ? "alert" : "status");
  const hasBody = Boolean(children) || Boolean(actions);

  return (
    <GlassAlert
      role={resolvedRole}
      tone={GLASS_ALERT_TONE[variant]}
      data-variant={variant}
      className={cx("ui-banner", variant !== "info" && `ui-banner--${variant}`, className)}
      icon={<span className="ui-banner__icon">{icon ?? getDefaultBannerIcon(variant)}</span>}
      title={title ? <span className="ui-banner__title">{title}</span> : undefined}
      {...rest}
    >
      {hasBody ? (
        <>
          {children ? <div className="ui-banner__body">{children}</div> : null}
          {actions ? <div className="ui-banner__actions">{actions}</div> : null}
        </>
      ) : null}
    </GlassAlert>
  );
}

/* -------------------------------------------------------------------------- */
/* Card                                                                       */
/* -------------------------------------------------------------------------- */

export interface CardProps extends Omit<React.HTMLAttributes<HTMLElement>, "title"> {
  readonly title?: React.ReactNode;
  readonly description?: React.ReactNode;
  readonly headerActions?: React.ReactNode;
  readonly footer?: React.ReactNode;
  readonly as?: "div" | "section" | "article";
  readonly children: React.ReactNode;
}

const CARD_ROLE: Record<"div" | "section" | "article", React.AriaRole | undefined> = {
  div: undefined,
  section: "region",
  article: "article",
};

export function Card({
  title,
  description,
  headerActions,
  footer,
  as,
  className,
  children,
  ...rest
}: CardProps): React.ReactElement {
  const titleId = React.useId();
  const kind = as ?? (title ? "section" : "div");
  const hasHeader = Boolean(title || description || headerActions);

  return (
    <GlassPanel
      variant="card"
      role={CARD_ROLE[kind]}
      className={cx("ui-card", className)}
      aria-labelledby={title ? titleId : undefined}
      {...rest}
    >
      {hasHeader ? (
        <div className="ui-card__header">
          <div>
            {title ? (
              <h2 id={titleId} className="ui-card__title">
                {title}
              </h2>
            ) : null}
            {description ? <p className="ui-card__description">{description}</p> : null}
          </div>
          {headerActions ? <div>{headerActions}</div> : null}
        </div>
      ) : null}
      <div>{children}</div>
      {footer ? <div className="ui-card__footer">{footer}</div> : null}
    </GlassPanel>
  );
}

/* -------------------------------------------------------------------------- */
/* Input & Textarea                                                           */
/* -------------------------------------------------------------------------- */

export interface InputProps extends React.InputHTMLAttributes<HTMLInputElement> {
  readonly label: string;
  readonly hint?: string;
  readonly error?: string;
  readonly hideLabel?: boolean;
  readonly policyLock?: EnterprisePolicyLock;
}

function describedByOf(...parts: Array<string | false | null | undefined>): string | undefined {
  const joined = parts.filter((part): part is string => Boolean(part)).join(" ");
  return joined || undefined;
}

function FieldFooter({
  hint,
  hintId,
  error,
  errorId,
  policyLock,
  lockId,
}: {
  readonly hint?: string | undefined;
  readonly hintId: string;
  readonly error?: string | undefined;
  readonly errorId: string;
  readonly policyLock?: EnterprisePolicyLock | undefined;
  readonly lockId: string;
}): React.ReactElement {
  return (
    <>
      {hint ? (
        <p id={hintId} className="ui-field__hint">
          {hint}
        </p>
      ) : null}
      {error ? (
        <p id={errorId} className="ui-field__error" role="alert">
          {error}
        </p>
      ) : null}
      {policyLock ? <PolicyLockIndicator id={lockId} lock={policyLock} /> : null}
    </>
  );
}

export const Input = React.forwardRef<HTMLInputElement, InputProps>(function Input(
  {
    label,
    hint,
    error,
    hideLabel = false,
    policyLock,
    id,
    disabled,
    required,
    className,
    "aria-describedby": ariaDescribedByProp,
    ...rest
  },
  ref,
) {
  const generatedId = React.useId();
  const inputId = id ?? generatedId;
  const hintId = `${inputId}-hint`;
  const errorId = `${inputId}-error`;
  const lockId = `${inputId}-lock`;

  return (
    <div className="ui-field">
      <label htmlFor={inputId} className={cx("ui-field__label", hideLabel && "sr-only")}>
        {label}
        {required ? <span aria-hidden="true"> *</span> : null}
      </label>
      <GlassInput
        ref={ref}
        id={inputId}
        required={required}
        disabled={Boolean(disabled || policyLock)}
        aria-invalid={error ? true : undefined}
        aria-describedby={describedByOf(
          hint && hintId,
          error && errorId,
          policyLock && lockId,
          ariaDescribedByProp,
        )}
        className={cx("ui-field__input", className)}
        {...rest}
      />
      <FieldFooter
        hint={hint}
        hintId={hintId}
        error={error}
        errorId={errorId}
        policyLock={policyLock}
        lockId={lockId}
      />
    </div>
  );
});

export interface TextareaProps extends React.TextareaHTMLAttributes<HTMLTextAreaElement> {
  readonly label: string;
  readonly hint?: string;
  readonly error?: string;
  readonly hideLabel?: boolean;
  readonly policyLock?: EnterprisePolicyLock;
}

export const Textarea = React.forwardRef<HTMLTextAreaElement, TextareaProps>(function Textarea(
  {
    label,
    hint,
    error,
    hideLabel = false,
    policyLock,
    id,
    disabled,
    required,
    className,
    "aria-describedby": ariaDescribedByProp,
    ...rest
  },
  ref,
) {
  const generatedId = React.useId();
  const textareaId = id ?? generatedId;
  const hintId = `${textareaId}-hint`;
  const errorId = `${textareaId}-error`;
  const lockId = `${textareaId}-lock`;

  return (
    <div className="ui-field">
      <label htmlFor={textareaId} className={cx("ui-field__label", hideLabel && "sr-only")}>
        {label}
        {required ? <span aria-hidden="true"> *</span> : null}
      </label>
      <GlassTextarea
        ref={ref}
        id={textareaId}
        required={required}
        disabled={Boolean(disabled || policyLock)}
        aria-invalid={error ? true : undefined}
        aria-describedby={describedByOf(
          hint && hintId,
          error && errorId,
          policyLock && lockId,
          ariaDescribedByProp,
        )}
        className={cx("ui-field__textarea", className)}
        {...rest}
      />
      <FieldFooter
        hint={hint}
        hintId={hintId}
        error={error}
        errorId={errorId}
        policyLock={policyLock}
        lockId={lockId}
      />
    </div>
  );
});

/* -------------------------------------------------------------------------- */
/* ConfirmDialog                                                              */
/* -------------------------------------------------------------------------- */

export interface ConfirmDialogProps {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly title: string;
  readonly description: string;
  readonly confirmLabel?: string;
  readonly cancelLabel?: string;
  readonly confirmVariant?: "primary" | "danger";
  readonly onConfirm: () => void | Promise<void>;
  readonly isConfirming?: boolean;
  readonly trigger?: React.ReactNode;
  readonly policyLock?: EnterprisePolicyLock;
  readonly portalContainer?: HTMLElement | null;
  readonly children?: React.ReactNode;
}

export function ConfirmDialog({
  open,
  onOpenChange,
  title,
  description,
  confirmLabel,
  cancelLabel,
  confirmVariant = "danger",
  onConfirm,
  isConfirming = false,
  trigger,
  policyLock,
  portalContainer,
  children,
}: ConfirmDialogProps): React.ReactElement {
  const intl = useSafeIntl();

  const resolvedConfirmLabel =
    confirmLabel ??
    intl.formatMessage({
      id: "ui.confirmDialog.confirm",
      defaultMessage: "Confirm",
    });

  const resolvedCancelLabel =
    cancelLabel ??
    intl.formatMessage({
      id: "ui.confirmDialog.cancel",
      defaultMessage: "Cancel",
    });

  const closeAriaLabel = intl.formatMessage({
    id: "ui.confirmDialog.close",
    defaultMessage: "Close dialog",
  });

  const handleConfirm = (): void => {
    if (isConfirming || policyLock) {
      return;
    }
    void onConfirm();
  };

  return (
    <GlassDialog open={open} onOpenChange={onOpenChange}>
      {trigger ? <GlassDialogTrigger asChild>{trigger}</GlassDialogTrigger> : null}
      <GlassDialogContent
        className="ui-dialog-content"
        closeLabel={closeAriaLabel}
        {...(portalContainer !== undefined ? { container: portalContainer } : {})}
      >
        <div className="ui-dialog-header">
          <GlassDialogTitle className="ui-dialog-title">{title}</GlassDialogTitle>
        </div>
        <GlassDialogDescription className="ui-dialog-description">
          {description}
        </GlassDialogDescription>
        {children}
        {policyLock ? <PolicyLockIndicator lock={policyLock} /> : null}
        <div className="ui-dialog-footer">
          <Button
            variant="secondary"
            disabled={isConfirming}
            onClick={() => {
              onOpenChange(false);
            }}
          >
            {resolvedCancelLabel}
          </Button>
          <Button
            variant={confirmVariant}
            disabled={isConfirming}
            {...(policyLock ? { policyLock } : {})}
            onClick={handleConfirm}
          >
            {resolvedConfirmLabel}
          </Button>
        </div>
      </GlassDialogContent>
    </GlassDialog>
  );
}

/* -------------------------------------------------------------------------- */
/* Tabs                                                                       */
/* -------------------------------------------------------------------------- */

export type TabsProps = React.ComponentPropsWithoutRef<typeof GlassTabs>;
export type TabsListProps = React.ComponentPropsWithoutRef<typeof GlassTabsList>;
export type TabsTriggerProps = React.ComponentPropsWithoutRef<typeof GlassTabsTrigger>;
export type TabsContentProps = React.ComponentPropsWithoutRef<typeof GlassTabsContent>;

export function Tabs({ className, ...props }: TabsProps): React.ReactElement {
  return <GlassTabs className={cx("ui-tabs", className)} {...props} />;
}

export function TabsList({ className, children, ...props }: TabsListProps): React.ReactElement {
  const anchor = React.useRef<HTMLSpanElement | null>(null);

  // The opaque themes draw a bar under the active tab that slides to the next one.
  React.useLayoutEffect(() => {
    const list = anchor.current?.parentElement;
    if (!list) {
      return;
    }
    let lastX = "";
    let lastW = "";
    const isGlassTheme = (): boolean =>
      typeof document !== "undefined" &&
      (document.documentElement.getAttribute("data-theme")?.startsWith("glass") ?? false);

    const place = (): void => {
      if (isGlassTheme()) {
        return;
      }
      const active = list.querySelector<HTMLElement>('[role="tab"][data-state="active"]');
      if (active) {
        const nextX = `${String(active.offsetLeft)}px`;
        const nextW = `${String(active.offsetWidth)}px`;
        if (nextX !== lastX) {
          lastX = nextX;
          list.style.setProperty("--tab-x", nextX);
        }
        if (nextW !== lastW) {
          lastW = nextW;
          list.style.setProperty("--tab-w", nextW);
        }
      }
    };
    place();
    const changes = new MutationObserver(place);
    changes.observe(list, { attributes: true, subtree: true, attributeFilter: ["data-state"] });
    const themeChanges = new MutationObserver(place);
    if (typeof document !== "undefined") {
      themeChanges.observe(document.documentElement, {
        attributes: true,
        attributeFilter: ["data-theme"],
      });
    }
    const resize = typeof ResizeObserver === "function" ? new ResizeObserver(place) : null;
    resize?.observe(list);
    return () => {
      changes.disconnect();
      themeChanges.disconnect();
      resize?.disconnect();
    };
  }, []);

  return (
    <GlassTabsList className={cx("ui-tabs-list", className)} {...props}>
      <span ref={anchor} hidden />
      {children}
    </GlassTabsList>
  );
}

export function TabsTrigger({ className, ...props }: TabsTriggerProps): React.ReactElement {
  return <GlassTabsTrigger className={cx("ui-tabs-trigger", className)} {...props} />;
}

export function TabsContent({ className, ...props }: TabsContentProps): React.ReactElement {
  return <GlassTabsContent className={cx("ui-tabs-content", className)} {...props} />;
}

/* -------------------------------------------------------------------------- */
/* Switch                                                                     */
/* -------------------------------------------------------------------------- */

export interface SwitchProps {
  readonly label: string;
  /** Keep the label for screen readers only, when the page shows its own words beside it. */
  readonly hideLabel?: boolean;
  readonly description?: string;
  readonly checked?: boolean;
  readonly defaultChecked?: boolean;
  readonly onCheckedChange?: (checked: boolean) => void;
  readonly disabled?: boolean;
  readonly id?: string;
  readonly name?: string;
  readonly policyLock?: EnterprisePolicyLock;
  readonly className?: string;
}

export function Switch({
  label,
  hideLabel = false,
  description,
  checked,
  defaultChecked,
  onCheckedChange,
  disabled,
  id,
  name,
  policyLock,
  className,
}: SwitchProps): React.ReactElement {
  const generatedId = React.useId();
  const switchId = id ?? generatedId;
  const labelId = `${switchId}-label`;
  const descriptionId = `${switchId}-description`;
  const lockId = `${switchId}-lock`;

  return (
    <div className={cx("stack", className)}>
      <div className="ui-switch-row">
        <div>
          <label
            id={labelId}
            htmlFor={switchId}
            className={cx("ui-field__label", hideLabel && "sr-only")}
          >
            {label}
          </label>
          {description ? (
            <p id={descriptionId} className="ui-field__hint">
              {description}
            </p>
          ) : null}
        </div>
        <GlassSwitch
          id={switchId}
          aria-labelledby={labelId}
          aria-describedby={describedByOf(description && descriptionId, policyLock && lockId)}
          disabled={Boolean(disabled || policyLock)}
          className="ui-switch-root"
          {...(checked !== undefined ? { checked } : {})}
          {...(defaultChecked !== undefined ? { defaultChecked } : {})}
          {...(onCheckedChange !== undefined ? { onCheckedChange } : {})}
          {...(name !== undefined ? { name } : {})}
        />
      </div>
      {policyLock ? <PolicyLockIndicator id={lockId} lock={policyLock} /> : null}
    </div>
  );
}

/* -------------------------------------------------------------------------- */
/* Select                                                                     */
/* -------------------------------------------------------------------------- */

export interface SelectOption {
  readonly value: string;
  readonly label: string;
  readonly disabled?: boolean;
}

export interface SelectProps {
  readonly label: string;
  readonly options: readonly SelectOption[];
  readonly value?: string;
  readonly defaultValue?: string;
  readonly onValueChange?: (value: string) => void;
  readonly placeholder?: string;
  readonly hint?: string;
  readonly error?: string;
  readonly disabled?: boolean;
  readonly required?: boolean;
  readonly id?: string;
  readonly name?: string;
  readonly hideLabel?: boolean;
  readonly policyLock?: EnterprisePolicyLock;
  readonly portalContainer?: HTMLElement | null;
  readonly className?: string;
}

export function Select({
  label,
  options,
  value,
  defaultValue,
  onValueChange,
  placeholder,
  hint,
  error,
  disabled,
  required,
  id,
  name,
  hideLabel = false,
  policyLock,
  portalContainer,
  className,
}: SelectProps): React.ReactElement {
  const intl = useSafeIntl();
  const generatedId = React.useId();
  const selectId = id ?? generatedId;
  const labelId = `${selectId}-label`;
  const hintId = `${selectId}-hint`;
  const errorId = `${selectId}-error`;
  const lockId = `${selectId}-lock`;

  const resolvedPlaceholder =
    placeholder ??
    intl.formatMessage({
      id: "ui.select.placeholder",
      defaultMessage: "Select an option",
    });

  return (
    <div className={cx("ui-field", className)}>
      <label
        id={labelId}
        htmlFor={selectId}
        className={cx("ui-field__label", hideLabel && "sr-only")}
      >
        {label}
        {required ? <span aria-hidden="true"> *</span> : null}
      </label>
      <GlassSelect
        disabled={Boolean(disabled || policyLock)}
        {...(required !== undefined ? { required } : {})}
        {...(value !== undefined ? { value } : {})}
        {...(defaultValue !== undefined ? { defaultValue } : {})}
        {...(onValueChange !== undefined ? { onValueChange } : {})}
        {...(name !== undefined ? { name } : {})}
      >
        <GlassSelectTrigger
          id={selectId}
          aria-labelledby={labelId}
          aria-describedby={describedByOf(hint && hintId, error && errorId, policyLock && lockId)}
          aria-invalid={error ? true : undefined}
          className="ui-select-trigger"
        >
          <GlassSelectValue placeholder={resolvedPlaceholder} />
        </GlassSelectTrigger>
        <GlassSelectContent
          className="ui-select-content"
          position="popper"
          sideOffset={4}
          {...(portalContainer !== undefined ? { container: portalContainer } : {})}
        >
          {options.map((option) => (
            <GlassSelectItem
              key={option.value}
              value={option.value}
              {...(option.disabled !== undefined ? { disabled: option.disabled } : {})}
              className="ui-select-item"
            >
              {option.label}
            </GlassSelectItem>
          ))}
        </GlassSelectContent>
      </GlassSelect>
      <FieldFooter
        hint={hint}
        hintId={hintId}
        error={error}
        errorId={errorId}
        policyLock={policyLock}
        lockId={lockId}
      />
    </div>
  );
}

/* -------------------------------------------------------------------------- */
/* Tooltip                                                                    */
/* -------------------------------------------------------------------------- */

const HasTooltipProviderContext = React.createContext(false);

export function TooltipProvider(
  props: React.ComponentProps<typeof GlassTooltipProvider>,
): React.ReactElement {
  return (
    <HasTooltipProviderContext.Provider value={true}>
      <GlassTooltipProvider {...props} />
    </HasTooltipProviderContext.Provider>
  );
}

interface NavigableRouter {
  navigate: (opts: {
    to: string;
    search?: Record<string, string>;
    replace?: boolean;
  }) => Promise<void> | void;
}

export interface AppLinkProps extends Omit<React.AnchorHTMLAttributes<HTMLAnchorElement>, "href"> {
  readonly to: string;
}

/** Internal navigation link using TanStack Router when mounted, falling back to anchor tags in tests. */
export const AppLink = React.forwardRef<HTMLAnchorElement, AppLinkProps>(function AppLink(
  { to, onClick, target, children, ...rest },
  ref,
) {
  const router = useRouter({ warn: false }) as unknown as NavigableRouter | undefined;

  return (
    <a
      ref={ref}
      href={to}
      target={target}
      onClick={(event) => {
        onClick?.(event);
        if (
          event.defaultPrevented ||
          event.button !== 0 ||
          event.metaKey ||
          event.ctrlKey ||
          event.shiftKey ||
          event.altKey ||
          target === "_blank" ||
          typeof router?.navigate !== "function"
        ) {
          return;
        }
        event.preventDefault();
        const url = new URL(to, "https://uggla.local");
        const search = url.search ? Object.fromEntries(url.searchParams.entries()) : undefined;
        void router.navigate(search ? { to: url.pathname, search } : { to: url.pathname });
      }}
      {...rest}
    >
      {children}
    </a>
  );
});

export interface TooltipProps {
  readonly content: React.ReactNode;
  readonly children: React.ReactElement;
  readonly side?: "top" | "right" | "bottom" | "left";
  readonly delayDuration?: number;
}

export function Tooltip({
  content,
  children,
  side = "top",
  delayDuration = 300,
}: TooltipProps): React.ReactElement {
  const hasProvider = React.useContext(HasTooltipProviderContext);
  const tip = (
    <GlassTooltip delayDuration={delayDuration}>
      <GlassTooltipTrigger asChild>{children}</GlassTooltipTrigger>
      <GlassTooltipContent side={side} sideOffset={6} className="ui-tooltip-content">
        {content}
      </GlassTooltipContent>
    </GlassTooltip>
  );
  // Reuse the app's single provider when mounted; fall back for standalone tests.
  return hasProvider ? tip : <GlassTooltipProvider>{tip}</GlassTooltipProvider>;
}

/** A placeholder shaped like what is loading. Decorative: the page also says "Loading". */
export function Skeleton({
  width,
  height = "1rem",
  className,
}: {
  readonly width?: string;
  readonly height?: string;
  readonly className?: string;
}): React.ReactElement {
  return (
    <GlassSkeleton
      aria-hidden="true"
      className={cx("ui-skeleton", className)}
      style={{ width: width ?? "100%", height }}
    />
  );
}
