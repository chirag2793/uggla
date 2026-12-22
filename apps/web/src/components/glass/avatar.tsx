import * as React from "react";
import * as AvatarPrimitive from "@radix-ui/react-avatar";
import clsx from "clsx";

export type AvatarSize = "xs" | "sm" | "md" | "lg" | "xl";
export type AvatarStatus = "online" | "away" | "busy" | "offline";

export type AvatarProps = Omit<React.HTMLAttributes<HTMLSpanElement>, "children"> & {
  readonly alt?: string;
  readonly fallback?: React.ReactNode;
  readonly name?: string;
  readonly size?: AvatarSize;
  readonly src?: string;
  readonly status?: AvatarStatus;
};

function initialsOf(name: string): string {
  const words = name.trim().split(/\s+/).filter(Boolean);
  if (words.length === 0) {
    return "";
  }
  const first = Array.from(words[0] ?? "")[0] ?? "";
  const last = words.length > 1 ? (Array.from(words[words.length - 1] ?? "")[0] ?? "") : "";
  return `${first}${last}`.toUpperCase();
}

export const GlassAvatar = React.forwardRef<HTMLSpanElement, AvatarProps>(function GlassAvatar(
  { alt, className, fallback, name, size = "md", src, status, ...props },
  forwardedRef,
) {
  const described = [alt ?? name, status].filter(Boolean).join(", ");
  return (
    <span
      aria-label={described || undefined}
      role={described ? "img" : undefined}
      {...props}
      ref={forwardedRef}
      className={clsx("ug-avatar", className)}
      data-size={size}
      data-status={status}
    >
      <AvatarPrimitive.Root className="ug-avatar-face">
        {src ? <AvatarPrimitive.Image alt="" className="ug-avatar-image" src={src} /> : null}
        <AvatarPrimitive.Fallback aria-hidden="true" className="ug-avatar-fallback">
          {fallback ?? (name ? initialsOf(name) : null)}
        </AvatarPrimitive.Fallback>
      </AvatarPrimitive.Root>
      {status ? <span aria-hidden="true" className="ug-avatar-status" /> : null}
    </span>
  );
});

export type AvatarGroupProps = React.HTMLAttributes<HTMLDivElement> & {
  readonly max?: number;
  readonly size?: AvatarSize;
};

export const GlassAvatarGroup = React.forwardRef<HTMLDivElement, AvatarGroupProps>(
  function GlassAvatarGroup({ children, className, max, size = "md", ...props }, forwardedRef) {
    const items = React.Children.toArray(children);
    const shown = max === undefined ? items : items.slice(0, Math.max(0, max));
    const hidden = items.length - shown.length;

    return (
      <div
        role="group"
        {...props}
        ref={forwardedRef}
        className={clsx("ug-avatar-group", className)}
        data-size={size}
      >
        {shown}
        {hidden > 0 ? (
          <span
            aria-label={`${String(hidden)} more`}
            className="ug-avatar"
            data-size={size}
            role="img"
          >
            <span aria-hidden="true" className="ug-avatar-face ug-avatar-more">
              +{hidden}
            </span>
          </span>
        ) : null}
      </div>
    );
  },
);
