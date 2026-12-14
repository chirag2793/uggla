import * as React from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import * as SelectPrimitive from "@radix-ui/react-select";
import * as SwitchPrimitive from "@radix-ui/react-switch";
import * as TabsPrimitive from "@radix-ui/react-tabs";
import * as TooltipPrimitive from "@radix-ui/react-tooltip";
import { Slot } from "@radix-ui/react-slot";
import { AlertTriangle, Check, ChevronDown, Hand, Info, Lock, ShieldAlert, X } from "lucide-react";
import { IntlContext, createIntl, createIntlCache, type IntlShape } from "react-intl";
import "@fontsource-variable/inter";
import "../styles/tailwind.css";
import "../tokens/index.css";
import "../styles/glass.css";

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

  if (asChild) {
    return (
      <Slot
        ref={ref}
        className={classes}
        aria-disabled={isDisabled ? true : undefined}
        onClick={handleClick}
        {...rest}
      >
        {children}
      </Slot>
    );
  }

  return (
    <button
      ref={ref}
      type={type}
      disabled={Boolean(disabled || policyLock)}
      aria-disabled={isDisabled ? true : undefined}
      className={classes}
      onClick={handleClick}
      {...rest}
    >
      {children}
    </button>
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

export function Badge({
  variant = "neutral",
  className,
  children,
  ...rest
}: BadgeProps): React.ReactElement {
  return (
    <span
      data-variant={variant}
      className={cx("ui-badge", variant !== "neutral" && `ui-badge--${variant}`, className)}
      {...rest}
    >
      {variant === "taint" ? <ShieldAlert size={12} aria-hidden="true" /> : null}
      {children}
    </span>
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

  return (
    <div
      role={resolvedRole}
      data-variant={variant}
      className={cx("ui-banner", variant !== "info" && `ui-banner--${variant}`, className)}
      {...rest}
    >
      <div className="ui-banner__lead">
        <span className="ui-banner__icon" aria-hidden="true">
          {icon ?? getDefaultBannerIcon(variant)}
        </span>
        <div>
          {title ? <p className="ui-banner__title">{title}</p> : null}
          {children ? <div className="ui-banner__body">{children}</div> : null}
        </div>
      </div>
      {actions ? <div className="ui-banner__actions">{actions}</div> : null}
    </div>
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
  const Component = as ?? (title ? "section" : "div");
  const hasHeader = Boolean(title || description || headerActions);

  return (
    <Component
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
    </Component>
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

  const describedBy = [
    hint ? hintId : undefined,
    error ? errorId : undefined,
    policyLock ? lockId : undefined,
    ariaDescribedByProp,
  ]
    .filter((part): part is string => Boolean(part))
    .join(" ");

  return (
    <div className="ui-field">
      <label htmlFor={inputId} className={cx("ui-field__label", hideLabel && "sr-only")}>
        {label}
        {required ? <span aria-hidden="true"> *</span> : null}
      </label>
      <input
        ref={ref}
        id={inputId}
        required={required}
        disabled={Boolean(disabled || policyLock)}
        aria-invalid={error ? true : undefined}
        aria-describedby={describedBy || undefined}
        className={cx("ui-field__input", className)}
        {...rest}
      />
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

  const describedBy = [
    hint ? hintId : undefined,
    error ? errorId : undefined,
    policyLock ? lockId : undefined,
    ariaDescribedByProp,
  ]
    .filter((part): part is string => Boolean(part))
    .join(" ");

  return (
    <div className="ui-field">
      <label htmlFor={textareaId} className={cx("ui-field__label", hideLabel && "sr-only")}>
        {label}
        {required ? <span aria-hidden="true"> *</span> : null}
      </label>
      <textarea
        ref={ref}
        id={textareaId}
        required={required}
        disabled={Boolean(disabled || policyLock)}
        aria-invalid={error ? true : undefined}
        aria-describedby={describedBy || undefined}
        className={cx("ui-field__textarea", className)}
        {...rest}
      />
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
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      {trigger ? <DialogPrimitive.Trigger asChild>{trigger}</DialogPrimitive.Trigger> : null}
      <DialogPrimitive.Portal
        {...(portalContainer !== undefined ? { container: portalContainer } : {})}
      >
        <DialogPrimitive.Overlay className="ui-dialog-overlay" />
        <DialogPrimitive.Content className="ui-dialog-content">
          <div className="ui-dialog-header">
            <DialogPrimitive.Title className="ui-dialog-title">{title}</DialogPrimitive.Title>
            <DialogPrimitive.Close asChild>
              <Button variant="ghost" size="sm" aria-label={closeAriaLabel}>
                <X size={16} aria-hidden="true" />
              </Button>
            </DialogPrimitive.Close>
          </div>
          <DialogPrimitive.Description className="ui-dialog-description">
            {description}
          </DialogPrimitive.Description>
          {children}
          {policyLock ? <PolicyLockIndicator lock={policyLock} /> : null}
          <div className="ui-dialog-footer">
            <DialogPrimitive.Close asChild>
              <Button variant="secondary" disabled={isConfirming}>
                {resolvedCancelLabel}
              </Button>
            </DialogPrimitive.Close>
            <Button
              variant={confirmVariant}
              disabled={isConfirming}
              {...(policyLock ? { policyLock } : {})}
              onClick={handleConfirm}
            >
              {resolvedConfirmLabel}
            </Button>
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}

/* -------------------------------------------------------------------------- */
/* Tabs                                                                       */
/* -------------------------------------------------------------------------- */

export type TabsProps = React.ComponentPropsWithoutRef<typeof TabsPrimitive.Root>;
export type TabsListProps = React.ComponentPropsWithoutRef<typeof TabsPrimitive.List>;
export type TabsTriggerProps = React.ComponentPropsWithoutRef<typeof TabsPrimitive.Trigger>;
export type TabsContentProps = React.ComponentPropsWithoutRef<typeof TabsPrimitive.Content>;

export function Tabs({ className, ...props }: TabsProps): React.ReactElement {
  return <TabsPrimitive.Root className={cx("ui-tabs", className)} {...props} />;
}

export function TabsList({ className, ...props }: TabsListProps): React.ReactElement {
  const ref = React.useRef<HTMLDivElement | null>(null);

  // A bar under the active tab slides to the next one instead of jumping.
  React.useLayoutEffect(() => {
    const list = ref.current;
    if (!list) {
      return;
    }
    const place = (): void => {
      const active = list.querySelector<HTMLElement>('[data-state="active"]');
      if (active) {
        list.style.setProperty("--tab-x", `${String(active.offsetLeft)}px`);
        list.style.setProperty("--tab-w", `${String(active.offsetWidth)}px`);
      }
    };
    place();
    const changes = new MutationObserver(place);
    changes.observe(list, { attributes: true, subtree: true, attributeFilter: ["data-state"] });
    const resize = typeof ResizeObserver === "function" ? new ResizeObserver(place) : null;
    resize?.observe(list);
    return () => {
      changes.disconnect();
      resize?.disconnect();
    };
  }, []);

  return <TabsPrimitive.List ref={ref} className={cx("ui-tabs-list", className)} {...props} />;
}

export function TabsTrigger({ className, ...props }: TabsTriggerProps): React.ReactElement {
  return <TabsPrimitive.Trigger className={cx("ui-tabs-trigger", className)} {...props} />;
}

export function TabsContent({ className, ...props }: TabsContentProps): React.ReactElement {
  return <TabsPrimitive.Content className={cx("ui-tabs-content", className)} {...props} />;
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

  const describedBy = [description ? descriptionId : undefined, policyLock ? lockId : undefined]
    .filter((part): part is string => Boolean(part))
    .join(" ");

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
        <SwitchPrimitive.Root
          id={switchId}
          aria-labelledby={labelId}
          aria-describedby={describedBy || undefined}
          disabled={Boolean(disabled || policyLock)}
          className="ui-switch-root"
          {...(checked !== undefined ? { checked } : {})}
          {...(defaultChecked !== undefined ? { defaultChecked } : {})}
          {...(onCheckedChange !== undefined ? { onCheckedChange } : {})}
          {...(name !== undefined ? { name } : {})}
        >
          <SwitchPrimitive.Thumb className="ui-switch-thumb" />
        </SwitchPrimitive.Root>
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

  const describedBy = [
    hint ? hintId : undefined,
    error ? errorId : undefined,
    policyLock ? lockId : undefined,
  ]
    .filter((part): part is string => Boolean(part))
    .join(" ");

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
      <SelectPrimitive.Root
        disabled={Boolean(disabled || policyLock)}
        {...(required !== undefined ? { required } : {})}
        {...(value !== undefined ? { value } : {})}
        {...(defaultValue !== undefined ? { defaultValue } : {})}
        {...(onValueChange !== undefined ? { onValueChange } : {})}
        {...(name !== undefined ? { name } : {})}
      >
        <SelectPrimitive.Trigger
          id={selectId}
          aria-labelledby={labelId}
          aria-describedby={describedBy || undefined}
          aria-invalid={error ? true : undefined}
          className="ui-select-trigger"
        >
          <SelectPrimitive.Value placeholder={resolvedPlaceholder} />
          <SelectPrimitive.Icon aria-hidden="true">
            <ChevronDown size={16} />
          </SelectPrimitive.Icon>
        </SelectPrimitive.Trigger>
        <SelectPrimitive.Portal
          {...(portalContainer !== undefined ? { container: portalContainer } : {})}
        >
          <SelectPrimitive.Content className="ui-select-content" position="popper" sideOffset={4}>
            <SelectPrimitive.Viewport className="ui-select-viewport">
              {options.map((option) => (
                <SelectPrimitive.Item
                  key={option.value}
                  value={option.value}
                  {...(option.disabled !== undefined ? { disabled: option.disabled } : {})}
                  className="ui-select-item"
                >
                  <SelectPrimitive.ItemText>{option.label}</SelectPrimitive.ItemText>
                  <SelectPrimitive.ItemIndicator aria-hidden="true">
                    <Check size={14} />
                  </SelectPrimitive.ItemIndicator>
                </SelectPrimitive.Item>
              ))}
            </SelectPrimitive.Viewport>
          </SelectPrimitive.Content>
        </SelectPrimitive.Portal>
      </SelectPrimitive.Root>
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
    </div>
  );
}

/* -------------------------------------------------------------------------- */
/* Tooltip                                                                    */
/* -------------------------------------------------------------------------- */

export const TooltipProvider = TooltipPrimitive.Provider;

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
  return (
    <TooltipPrimitive.Root delayDuration={delayDuration}>
      <TooltipPrimitive.Trigger asChild>{children}</TooltipPrimitive.Trigger>
      <TooltipPrimitive.Portal>
        <TooltipPrimitive.Content side={side} sideOffset={6} className="ui-tooltip-content">
          {content}
          <TooltipPrimitive.Arrow />
        </TooltipPrimitive.Content>
      </TooltipPrimitive.Portal>
    </TooltipPrimitive.Root>
  );
}

/** A grey placeholder shaped like what is loading. Decorative: the page also says "Loading". */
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
    <span
      aria-hidden="true"
      className={cx("ui-skeleton", className)}
      style={{ width: width ?? "100%", height }}
    />
  );
}
