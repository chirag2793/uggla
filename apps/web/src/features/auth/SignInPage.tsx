import * as React from "react";
import { Button, Tooltip } from "../../components/ui";
import {
  ArrowLeft,
  ArrowRight,
  ChevronRight,
  Eye,
  EyeOff,
  Loader2,
  Monitor,
  ShieldCheck,
  SquareTerminal,
  Users,
} from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import { ApiError } from "../../api/client";
import type { UiSession } from "../../api/types";
import { BrandMark } from "../../components/BrandMark";
import { useUgglaApp } from "../../state/sessionStore";
import {
  CapsLockHint,
  ServerStatus,
  StrengthHint,
  useCapsLock,
  useServerReach,
} from "./LoginExtras";

/**
 * The signed-out page: what Uggla is on one side, and on the other one of three cards. A fresh
 * install shows "Create your admin account", gated by the install token; after that, "Sign in"
 * with a username and password, or the install token when locked out. The two are never shown
 * together.
 */

const REPO = "https://github.com/chirag2793/orcinusbot";
const LINKS = {
  docs: `${REPO}/blob/main/docs/running-the-server.md`,
  privacy: `${REPO}/blob/main/docs/running-the-server.md#where-your-data-lives`,
  issues: `${REPO}/issues/new`,
} as const;

const ERROR_ID = "signin-error";

type Field = "token" | "username" | "password" | "confirm";

interface FormError {
  readonly message: string;
  readonly fields: readonly Field[];
}

function errorText(err: unknown, fallback: string): string {
  if (err instanceof ApiError && err.status !== 0 && err.message.trim().length > 0) {
    return err.message;
  }
  return fallback;
}

interface FieldProps extends Omit<React.InputHTMLAttributes<HTMLInputElement>, "id"> {
  readonly id: string;
  readonly label: string;
  readonly hint?: React.ReactNode;
  /** Shown on the label's row, after the field in tab order. */
  readonly trailing?: React.ReactNode;
  readonly invalid?: boolean;
  /** A password-style field with a show/hide toggle. */
  readonly secret?: boolean;
  readonly revealLabel?: string;
}

function LoginField({
  id,
  label,
  hint,
  trailing,
  invalid = false,
  secret = false,
  revealLabel,
  type,
  ...rest
}: FieldProps): React.ReactElement {
  const intl = useIntl();
  const [shown, setShown] = React.useState(false);
  const hintId = hint ? `${id}-hint` : undefined;
  const describedBy = [invalid ? ERROR_ID : undefined, hintId].filter(Boolean).join(" ");
  return (
    <div className="signin__field">
      <label htmlFor={id} className="signin__label">
        {label}
      </label>
      <div className="signin__control">
        <input
          {...rest}
          id={id}
          className="signin__input"
          type={secret ? (shown ? "text" : "password") : (type ?? "text")}
          aria-invalid={invalid || undefined}
          aria-describedby={describedBy || undefined}
          spellCheck={false}
        />
        {secret ? (
          <Tooltip
            content={
              revealLabel ??
              intl.formatMessage({ id: "auth.revealPassword", defaultMessage: "Show password" })
            }
          >
            <button
              type="button"
              className="signin__reveal"
              aria-pressed={shown}
              aria-label={
                revealLabel ??
                intl.formatMessage({ id: "auth.revealPassword", defaultMessage: "Show password" })
              }
              onClick={() => {
                setShown((prev) => !prev);
              }}
            >
              {shown ? (
                <EyeOff size={18} aria-hidden="true" />
              ) : (
                <Eye size={18} aria-hidden="true" />
              )}
            </button>
          </Tooltip>
        ) : null}
      </div>
      {trailing ? <div className="signin__trailing">{trailing}</div> : null}
      {hint ? (
        <div id={hintId} className="signin__hint">
          {hint}
        </div>
      ) : null}
    </div>
  );
}

function SubmitButton({
  busy,
  children,
  busyLabel,
}: {
  readonly busy: boolean;
  readonly children: React.ReactNode;
  readonly busyLabel: React.ReactNode;
}): React.ReactElement {
  return (
    <Button
      type="submit"
      variant="primary"
      className="signin__submit"
      disabled={busy}
      aria-busy={busy}
    >
      {busy ? (
        <>
          <Loader2 size={18} aria-hidden="true" className="signin__status-spin" />
          {busyLabel}
        </>
      ) : (
        <>
          {children}
          <ArrowRight size={18} aria-hidden="true" />
        </>
      )}
    </Button>
  );
}

/** Network of bots behind the card. Decorative, and still when reduced motion is on. */
function NetworkRing(): React.ReactElement {
  const nodes: ReadonlyArray<readonly [number, number]> = [
    [0, -340],
    [240, -240],
    [338, -30],
    [290, 190],
    [150, 312],
    [-250, -254],
    [-300, -158],
    [-330, 70],
    [-230, 240],
  ];
  const path = (from: number, to: number): string =>
    nodes
      .slice(from, to)
      .map(([x, y], i) => `${i === 0 ? "M" : "L"}${String(x)} ${String(y)}`)
      .join(" ");
  return (
    <svg className="signin__ring" viewBox="-450 -450 900 900" aria-hidden="true" focusable="false">
      <circle className="signin__ring-outer" r="400" />
      <circle className="signin__ring-inner" r="340" />
      <path className="signin__ring-links" d={path(0, 5)} />
      <path className="signin__ring-links" d={path(5, 9)} />
      {nodes.map(([x, y]) => (
        <circle
          key={`${String(x)}:${String(y)}`}
          className="signin__ring-node"
          cx={x}
          cy={y}
          r="3"
        />
      ))}
    </svg>
  );
}

/** A still example of the approval queue. Decorative: hidden from screen readers and keys. */
function ApprovalExample(): React.ReactElement {
  return (
    <div className="signin__queue" aria-hidden="true" inert>
      <div className="signin__queue-head">
        <span className="signin__queue-label">
          <FormattedMessage id="auth.queueLabel" defaultMessage="Approval queue" />
        </span>
        <span className="signin__queue-pill">
          <span className="signin__queue-dot" />
          <FormattedMessage id="auth.queueWaiting" defaultMessage="Waiting for you" />
        </span>
      </div>
      <div className="signin__queue-body">
        <div>
          <p className="signin__queue-title">
            <FormattedMessage
              id="auth.queueTitle"
              defaultMessage="Email the weekly summary to the team"
            />
          </p>
          <p className="signin__queue-meta">
            <FormattedMessage
              id="auth.queueMeta"
              defaultMessage="Summary bot · 4 recipients · drafted 2 min ago"
            />
          </p>
        </div>
        <div className="signin__queue-actions">
          <button type="button" tabIndex={-1} className="signin__queue-review">
            <FormattedMessage id="auth.queueReview" defaultMessage="Review" />
          </button>
          <button type="button" tabIndex={-1} className="signin__queue-approve">
            <FormattedMessage id="auth.queueApprove" defaultMessage="Approve" />
          </button>
        </div>
      </div>
    </div>
  );
}

function Intro(): React.ReactElement {
  return (
    <section className="signin__intro" aria-labelledby="signin-headline">
      <p className="signin__eyebrow">
        <span className="signin__eyebrow-dot" aria-hidden="true" />
        <FormattedMessage id="auth.eyebrow" defaultMessage="Local-first AI coworkers" />
      </p>
      <h2 id="signin-headline" className="signin__headline">
        <span>
          <FormattedMessage id="auth.heroLead" defaultMessage="Runs on your machine." />
        </span>
        <span className="signin__headline-accent">
          <FormattedMessage id="auth.heroTail" defaultMessage="Asks before it acts." />
        </span>
      </h2>
      <p className="signin__lede">
        <FormattedMessage
          id="auth.heroBody"
          defaultMessage="Uggla's bots work in the background with your files and browser, and stop for your approval before anything that matters."
        />
      </p>
      <ul className="signin__points">
        <li>
          <span className="signin__point-icon" aria-hidden="true">
            <Monitor size={16} />
          </span>
          <FormattedMessage
            id="auth.pointOwn"
            defaultMessage="Your files, your browser, your computer. Nothing leaves without you."
          />
        </li>
        <li>
          <span className="signin__point-icon" aria-hidden="true">
            <ShieldCheck size={16} />
          </span>
          <FormattedMessage
            id="auth.pointAsk"
            defaultMessage="Reads and searches freely. Asks before sending, deleting or spending."
          />
        </li>
        <li>
          <span className="signin__point-icon" aria-hidden="true">
            <Users size={16} />
          </span>
          <FormattedMessage
            id="auth.pointTeam"
            defaultMessage="Bots hand work to each other and report back in one chat."
          />
        </li>
      </ul>
      <ApprovalExample />
    </section>
  );
}

type View = "password" | "token";

export interface SignInPageProps {
  /** Hosted single sign-on, shown above the form when enabled. */
  readonly sso?: React.ReactNode;
  /** An error from outside the form, such as a failed SSO start. */
  readonly outsideError?: string | null;
}

export function SignInPage({ sso, outsideError = null }: SignInPageProps): React.ReactElement {
  const intl = useIntl();
  const {
    api,
    session,
    sessionLoading,
    sessionExpired,
    setSession,
    refreshSession,
    refreshPolicyLock,
  } = useUgglaApp();
  const reconnect = React.useCallback(() => {
    void refreshSession();
  }, [refreshSession]);
  const reach = useServerReach(api, reconnect);

  // Learn whether an account exists once the server answers, if the first look failed.
  const asked = React.useRef(false);
  React.useEffect(() => {
    if (
      reach === "up" &&
      session?.password_sign_in === undefined &&
      !sessionLoading &&
      !asked.current
    ) {
      asked.current = true;
      void refreshSession();
    }
  }, [reach, session, sessionLoading, refreshSession]);

  // The server always says which sign-in it offers; until it has, assume the usual local
  // set-up of username and password.
  const passwordSignIn = session?.password_sign_in !== false;
  const firstRun = session?.password_sign_in === true && session.account_exists === false;
  const [chosen, setChosen] = React.useState<View>("password");
  const view: View | "setup" = firstRun ? "setup" : passwordSignIn ? chosen : "token";

  const [token, setToken] = React.useState("");
  const [username, setUsername] = React.useState("");
  const [password, setPassword] = React.useState("");
  const [confirm, setConfirm] = React.useState("");
  const [error, setError] = React.useState<FormError | null>(null);
  const [busy, setBusy] = React.useState(false);
  const { capsLock, onKey } = useCapsLock();

  // Put the cursor in the first field of whichever card is showing.
  React.useEffect(() => {
    const first = document.getElementById(
      view === "setup"
        ? "setup-token"
        : view === "token"
          ? "local-install-token"
          : "login-username",
    );
    if (first instanceof HTMLInputElement && document.activeElement === document.body) {
      first.focus();
    }
  }, [view]);

  const switchTo = (next: View): void => {
    setError(null);
    setPassword("");
    setChosen(next);
  };

  const signedIn = (next: UiSession): void => {
    setPassword("");
    setConfirm("");
    setToken("");
    setSession(next);
    if (next.authenticated) {
      void refreshPolicyLock();
    }
  };

  const generic = intl.formatMessage({
    id: "auth.genericError",
    defaultMessage: "Something went wrong. Check that Uggla is running, then try again.",
  });

  const run = async (
    check: () => FormError | null,
    send: () => Promise<UiSession>,
    failedFields: (err: unknown) => readonly Field[],
  ): Promise<void> => {
    const problem = check();
    setError(problem);
    if (problem) {
      return;
    }
    setBusy(true);
    try {
      signedIn(await send());
    } catch (err) {
      setError({ message: errorText(err, generic), fields: failedFields(err) });
    } finally {
      setBusy(false);
    }
  };

  const onPasswordSubmit = (event: React.SyntheticEvent<HTMLFormElement>): void => {
    event.preventDefault();
    void run(
      () => {
        const missing: Field[] = [];
        if (username.trim().length === 0) missing.push("username");
        if (password.length === 0) missing.push("password");
        return missing.length > 0
          ? {
              message: intl.formatMessage({
                id: "auth.passwordRequired",
                defaultMessage: "Enter your username and password.",
              }),
              fields: missing,
            }
          : null;
      },
      () => api.passwordLogin({ username: username.trim(), password }),
      () => ["username", "password"],
    );
  };

  const tokenMissing = (): FormError | null =>
    token.trim().length === 0
      ? {
          message: intl.formatMessage({
            id: "auth.tokenRequired",
            defaultMessage: "Enter the install token.",
          }),
          fields: ["token"],
        }
      : null;

  const onTokenSubmit = (event: React.SyntheticEvent<HTMLFormElement>): void => {
    event.preventDefault();
    void run(
      tokenMissing,
      () => api.localLogin({ token: token.trim() }),
      () => ["token"],
    );
  };

  const onSetupSubmit = (event: React.SyntheticEvent<HTMLFormElement>): void => {
    event.preventDefault();
    void run(
      () => {
        const missingToken = tokenMissing();
        if (missingToken) return missingToken;
        if (username.trim().length === 0) {
          return {
            message: intl.formatMessage({
              id: "auth.usernameRequired",
              defaultMessage: "Choose a username.",
            }),
            fields: ["username"],
          };
        }
        if (password.length < 10) {
          return {
            message: intl.formatMessage({
              id: "auth.passwordTooShort",
              defaultMessage: "Use at least 10 characters for the password.",
            }),
            fields: ["password"],
          };
        }
        // Two fields the person just typed, compared in their own browser: nothing to time.
        // eslint-disable-next-line security/detect-possible-timing-attacks
        if (password !== confirm) {
          return {
            message: intl.formatMessage({
              id: "auth.passwordsDiffer",
              defaultMessage: "The two passwords are not the same.",
            }),
            fields: ["confirm"],
          };
        }
        return null;
      },
      () => api.setupOwner({ token: token.trim(), username: username.trim(), password }),
      (err) => {
        const status = err instanceof ApiError ? err.status : 0;
        if (status === 409) {
          // Someone made the account meanwhile: show the sign-in card.
          void refreshSession();
        }
        return status === 401 ? ["token"] : status === 422 ? ["password"] : [];
      },
    );
  };

  const invalid = (field: Field): boolean => error?.fields.includes(field) === true;
  const message = error?.message ?? outsideError;

  const tokenHint = (
    <FormattedMessage
      id="auth.tokenHint"
      defaultMessage="Printed in your terminal when Uggla starts."
    />
  );
  const tokenField = (id: string): React.ReactElement => (
    <LoginField
      id={id}
      name="install_token"
      label={intl.formatMessage({ id: "auth.localTokenLabel", defaultMessage: "Install token" })}
      secret
      revealLabel={intl.formatMessage({ id: "auth.revealToken", defaultMessage: "Show token" })}
      autoComplete="off"
      hint={tokenHint}
      value={token}
      invalid={invalid("token")}
      onKeyDown={onKey}
      onKeyUp={onKey}
      onChange={(event) => {
        setToken(event.target.value);
      }}
    />
  );

  return (
    <div className="signin">
      <div className="signin__frame">
        <div className="signin__brand">
          <BrandMark size={34} />
          <span>Uggla</span>
        </div>

        <div className="signin__stage">
          <div className="signin__anchor">
            <NetworkRing />
            <section className="signin__card" aria-labelledby="signin-title">
              <header className="signin__head">
                <h1 id="signin-title" className="signin__title">
                  {view === "setup" ? (
                    <FormattedMessage
                      id="auth.setupTitle"
                      defaultMessage="Create your admin account"
                    />
                  ) : view === "token" ? (
                    <FormattedMessage
                      id="auth.tokenTitle"
                      defaultMessage="Sign in with the install token"
                    />
                  ) : (
                    <FormattedMessage id="auth.signInTitle" defaultMessage="Sign in" />
                  )}
                </h1>
                <p className="signin__welcome">
                  {view === "setup" ? (
                    <FormattedMessage
                      id="auth.setupLede"
                      defaultMessage="Uggla is running here for the first time. Choose the name and password you will sign in with."
                    />
                  ) : view === "token" ? (
                    <FormattedMessage
                      id="auth.tokenLede"
                      defaultMessage="Use the token Uggla prints in your terminal when it starts."
                    />
                  ) : (
                    <FormattedMessage
                      id="auth.welcomeBack"
                      defaultMessage="Welcome back to Uggla."
                    />
                  )}
                </p>
              </header>

              <ServerStatus reach={reach} session={session} />

              {sessionExpired ? (
                <p className="signin__notice" data-testid="session-expired-banner" role="status">
                  <FormattedMessage
                    id="auth.sessionExpired"
                    defaultMessage="Your session has expired. Please sign in again."
                  />
                </p>
              ) : null}

              <div id={ERROR_ID} className="signin__error" role="alert" aria-live="assertive">
                {message ?? null}
              </div>

              {sso && view !== "setup" ? (
                <>
                  {sso}
                  <p className="signin__or">
                    <FormattedMessage id="auth.or" defaultMessage="or" />
                  </p>
                </>
              ) : null}

              {view === "setup" ? (
                <form className="signin__form" noValidate onSubmit={onSetupSubmit}>
                  {tokenField("setup-token")}
                  <LoginField
                    id="setup-username"
                    name="username"
                    label={intl.formatMessage({ id: "auth.username", defaultMessage: "Username" })}
                    autoComplete="username"
                    value={username}
                    invalid={invalid("username")}
                    onChange={(event) => {
                      setUsername(event.target.value);
                    }}
                  />
                  <LoginField
                    id="setup-password"
                    name="new-password"
                    label={intl.formatMessage({ id: "auth.password", defaultMessage: "Password" })}
                    secret
                    autoComplete="new-password"
                    value={password}
                    invalid={invalid("password")}
                    hint={<StrengthHint password={password} username={username} />}
                    onKeyDown={onKey}
                    onKeyUp={onKey}
                    onChange={(event) => {
                      setPassword(event.target.value);
                    }}
                  />
                  <LoginField
                    id="setup-confirm"
                    name="confirm-password"
                    label={intl.formatMessage({
                      id: "auth.confirmPassword",
                      defaultMessage: "Confirm password",
                    })}
                    secret
                    revealLabel={intl.formatMessage({
                      id: "auth.revealConfirm",
                      defaultMessage: "Show confirmed password",
                    })}
                    autoComplete="new-password"
                    value={confirm}
                    invalid={invalid("confirm")}
                    onKeyDown={onKey}
                    onKeyUp={onKey}
                    onChange={(event) => {
                      setConfirm(event.target.value);
                    }}
                  />
                  {capsLock ? <CapsLockHint /> : null}
                  <SubmitButton
                    busy={busy}
                    busyLabel={
                      <FormattedMessage
                        id="auth.creatingAccount"
                        defaultMessage="Creating account…"
                      />
                    }
                  >
                    <FormattedMessage id="auth.createAccount" defaultMessage="Create account" />
                  </SubmitButton>
                </form>
              ) : view === "token" ? (
                <>
                  <form className="signin__form" noValidate onSubmit={onTokenSubmit}>
                    {tokenField("local-install-token")}
                    {capsLock ? <CapsLockHint /> : null}
                    <SubmitButton
                      busy={busy}
                      busyLabel={
                        <FormattedMessage id="auth.signingIn" defaultMessage="Signing in…" />
                      }
                    >
                      <FormattedMessage id="auth.signIn" defaultMessage="Sign in" />
                    </SubmitButton>
                  </form>
                  {passwordSignIn ? (
                    <button
                      type="button"
                      className="signin__back"
                      onClick={() => {
                        switchTo("password");
                      }}
                    >
                      <ArrowLeft size={16} aria-hidden="true" />
                      <FormattedMessage
                        id="auth.usePassword"
                        defaultMessage="Back to username and password"
                      />
                    </button>
                  ) : null}
                </>
              ) : (
                <>
                  <form className="signin__form" noValidate onSubmit={onPasswordSubmit}>
                    <LoginField
                      id="login-username"
                      name="username"
                      label={intl.formatMessage({
                        id: "auth.username",
                        defaultMessage: "Username",
                      })}
                      autoComplete="username"
                      value={username}
                      invalid={invalid("username")}
                      onChange={(event) => {
                        setUsername(event.target.value);
                      }}
                    />
                    <LoginField
                      id="login-password"
                      name="password"
                      label={intl.formatMessage({
                        id: "auth.password",
                        defaultMessage: "Password",
                      })}
                      secret
                      autoComplete="current-password"
                      value={password}
                      invalid={invalid("password")}
                      onKeyDown={onKey}
                      onKeyUp={onKey}
                      onChange={(event) => {
                        setPassword(event.target.value);
                      }}
                      trailing={
                        <button
                          type="button"
                          className="signin__link"
                          onClick={() => {
                            switchTo("token");
                          }}
                        >
                          <FormattedMessage id="auth.forgot" defaultMessage="Forgot password?" />
                        </button>
                      }
                    />
                    {capsLock ? <CapsLockHint /> : null}
                    <SubmitButton
                      busy={busy}
                      busyLabel={
                        <FormattedMessage id="auth.signingIn" defaultMessage="Signing in…" />
                      }
                    >
                      <FormattedMessage id="auth.signIn" defaultMessage="Sign in" />
                    </SubmitButton>
                  </form>
                  <p className="signin__or">
                    <FormattedMessage id="auth.or" defaultMessage="or" />
                  </p>
                  <button
                    type="button"
                    className="signin__alt"
                    onClick={() => {
                      switchTo("token");
                    }}
                  >
                    <SquareTerminal size={22} aria-hidden="true" className="signin__alt-icon" />
                    <span className="signin__alt-text">
                      <span className="signin__alt-title">
                        <FormattedMessage
                          id="auth.useToken"
                          defaultMessage="Locked out? Use the install token"
                        />
                      </span>
                      <span className="signin__alt-sub">{tokenHint}</span>
                    </span>
                    <ChevronRight size={18} aria-hidden="true" />
                  </button>
                </>
              )}
            </section>
          </div>
          <p className="signin__note">
            <ShieldCheck size={16} aria-hidden="true" />
            <FormattedMessage
              id="auth.firstRunNote"
              defaultMessage="First run sets up your own admin account. No default passwords."
            />
          </p>
        </div>

        <Intro />

        <footer className="signin__footer">
          <span>
            {session?.server_version ? (
              <FormattedMessage
                id="auth.footerVersion"
                defaultMessage="Uggla v{version} · Data stays on this computer"
                values={{ version: session.server_version }}
              />
            ) : (
              <FormattedMessage
                id="auth.footerPlain"
                defaultMessage="Uggla · Data stays on this computer"
              />
            )}
          </span>
          <nav
            className="signin__links"
            aria-label={intl.formatMessage({ id: "auth.footerNav", defaultMessage: "About Uggla" })}
          >
            <a href={LINKS.docs} target="_blank" rel="noreferrer noopener">
              <FormattedMessage id="auth.footerDocs" defaultMessage="Docs" />
            </a>
            <span aria-hidden="true">·</span>
            <a href={LINKS.privacy} target="_blank" rel="noreferrer noopener">
              <FormattedMessage id="auth.footerPrivacy" defaultMessage="Privacy" />
            </a>
            <span aria-hidden="true">·</span>
            <a href={LINKS.issues} target="_blank" rel="noreferrer noopener">
              <FormattedMessage id="auth.footerIssue" defaultMessage="Report an issue" />
            </a>
          </nav>
        </footer>
      </div>
    </div>
  );
}
