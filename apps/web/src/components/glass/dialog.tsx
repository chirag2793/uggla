import type * as React from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import clsx from "clsx";
import { X } from "lucide-react";

export const Dialog = DialogPrimitive.Root;
export const DialogTrigger = DialogPrimitive.Trigger;
export const DialogPortal = DialogPrimitive.Portal;
export const DialogTitle = DialogPrimitive.Title;
export const DialogDescription = DialogPrimitive.Description;

export const GlassDialog = Dialog;
export const GlassDialogTrigger = DialogTrigger;
export const GlassDialogPortal = DialogPortal;
export const GlassDialogTitle = DialogTitle;
export const GlassDialogDescription = DialogDescription;

export function DialogOverlay({
  className,
  ...rest
}: React.ComponentPropsWithoutRef<typeof DialogPrimitive.Overlay>): React.ReactElement {
  return <DialogPrimitive.Overlay className={clsx("ug-dialog-overlay", className)} {...rest} />;
}

export const GlassDialogOverlay = DialogOverlay;

export type DialogContentProps = React.ComponentPropsWithoutRef<typeof DialogPrimitive.Content> & {
  readonly closeLabel?: string;
  readonly container?: HTMLElement | null;
};

export function DialogContent({
  className,
  children,
  closeLabel = "Close dialog",
  container,
  ...props
}: DialogContentProps): React.ReactElement {
  return (
    <DialogPortal {...(container !== undefined ? { container } : {})}>
      <DialogOverlay />
      <DialogPrimitive.Content
        className={clsx(
          "ug-dialog-content",
          "ug-glass",
          "ug-glass--elevated",
          "ug-glass--grain",
          "ug-glass--edge",
          className,
        )}
        {...props}
      >
        {children}
        <DialogPrimitive.Close aria-label={closeLabel} className="ug-dialog-close">
          <X size={16} aria-hidden="true" />
        </DialogPrimitive.Close>
      </DialogPrimitive.Content>
    </DialogPortal>
  );
}

export const GlassDialogContent = DialogContent;
