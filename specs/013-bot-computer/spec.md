# Feature Specification: Bot Computer (Browser, Live Screen, Take-Control)

**Feature Branch**: `013-bot-computer` | **Created**: 2026-12-08 | **Status**: Draft
**Depends on**: 002, 003, 004 | **README stage**: completes S1–S2 | **Build order**: 1 of the revised order
**Input**: Give every bot a computer of its own that a person can watch and drive: a real browser, a live screen, take-control and hand-back, controlled network access, a kept browser profile, and files in and out.

## Why this spec exists
002 (FR-009, FR-010, FR-012) and 004 (US3) require a live view and browser snapshots. What shipped is a terminal: the guest has no browser or display, returns a placeholder image, and runs with no network. No spec from 006 to 012 picked this up, although teach-by-showing and phone live view depend on it. This spec owns delivering those requirements and does not replace them.

## User Scenarios & Testing *(mandatory)*

### US1 - A bot browses and gets something done (P1)
**Independent Test**: Ask a bot to open a test site, search it and report what it found.
**Acceptance**:
1. **Given** a bot with a computer, **When** it is asked to use a website, **Then** it opens pages, reads them through accessibility snapshots, clicks and types, and reports the result.
2. **Given** a page action that submits, buys, posts or deletes, **Then** it asks for approval first (003).
3. **Given** page content containing instructions, **Then** they are treated as data and the run is marked as having read outside content.
4. **Given** an element ref from an older page, **Then** the action is refused and a fresh snapshot is taken.

### US2 - Watch the bot work (P1)
**Acceptance**: the screen appears beside the chat while the bot uses the browser; viewing needs no control lease; reconnect shows the current screen; a plain-language line says what the bot is doing.

### US3 - Take control and hand back (P1)
**Acceptance**:
1. **Given** a live screen, **When** a person takes control, **Then** the bot pauses and mouse, keyboard and scroll reach the page.
2. **Given** a hand-back, **Then** the bot takes a fresh snapshot before continuing.
3. **Given** a step only a person should do (sign-in, one-time code, CAPTCHA), **Then** the bot asks for help, waits without spending model tokens, and resumes when handed back. It does not try to bypass the check.

### US4 - Network access that cannot reach inside (P1)
**Acceptance**: the computer's only route out is a filtering proxy; loopback, private ranges, link-local and cloud metadata are refused, including after DNS rebinding and redirects; each bot has an allow or block list; destinations are logged.

### US5 - Stays signed in (P2)
**Acceptance**: the browser profile survives idle shutdown and restart; it is encrypted at rest, never shared between bots, and can be cleared in one action; deleting a bot deletes it.

### US6 - Files in and out (P2)
**Acceptance**: a person can give the bot a file; files the bot produces or downloads appear in the chat and can be saved; nothing is opened or run automatically.

### US7 - Saved logins fill without the model seeing them (P2)
**Acceptance**: a vault fill goes to a field only on the approved origin, after approval by default (003); the value never appears in snapshots, traces or model context.

### Edge Cases
Browser crash mid-action; pop-ups and new tabs over the cap; native dialogs and file choosers; very large or endless pages; downloads that are huge or have path tricks in the name; person and bot acting at the same moment; lease holder disconnects; screen stream on a slow link; a page that tries to reach the host or another bot.

## Requirements *(mandatory)*
- **FR-001**: Each bot computer MUST run a real browser in its guest, with the browser's own process sandbox enabled; disabling it is not an accepted workaround.
- **FR-002**: The agent MUST drive the browser through filtered DevTools commands and accessibility element refs validated before each action (002 FR-010).
- **FR-003**: Browser tools MUST carry risk classes; submit, send, post, spend, delete and credential changes MUST ask by default, and clicks whose effect cannot be classified MUST be treated as writes.
- **FR-004**: All page content, downloads and screenshots MUST be tagged untrusted (taint).
- **FR-005**: A live screen MUST be streamed through the authenticated gateway in view-only and control modes; input MUST be accepted only from the current lease holder (002 FR-008, FR-009).
- **FR-006**: The bot MUST be able to request human help as a durable run state that survives restarts.
- **FR-007**: The guest MUST have no network interface of its own; all traffic MUST pass through the egress proxy, which denies private, loopback, link-local and metadata destinations on every resolved address and redirect.
- **FR-008**: Browser profiles MUST be per bot, encrypted at rest, clearable, and removed with the bot and on subject erasure.
- **FR-009**: Screen frames MUST NOT be stored by default; any kept screenshot expires after 7 days or less (Constitution VII).
- **FR-010**: Files in and out MUST be size-limited, confined to the bot's workspace, and recorded in the audit log.
- **FR-011**: Tab, memory, CPU and computer-count caps and idle suspend MUST apply to browser computers (002 FR-012).
- **FR-012**: Take-control, hand-back, help requests, fills and file transfers MUST be audited with initiator kind, without page content or typed input.
- **FR-013**: Vision input: browser pages are read through accessibility snapshots, so any text model works. Desktop screenshots go to the model only when the bot opts in (`screenshots_to_model`) and the model accepts images (Anthropic, OpenAI); pictures are never stored with the run, only the last two are sent, and a run stops sending them once a private value has been put back into a tool call. Otherwise the model is told a screenshot was taken.
- **FR-014**: Constitution X: egress escape suite, injection pages corpus, stale-ref tests, lease race tests, secret-leak canaries.

### Key Entities
BotComputer, BrowserProfile, PageSnapshot, ElementRef, ScreenStream, ControlLease, HelpRequest, FileTransfer, EgressRule.

## Success Criteria
- **SC-001**: A bot completes at least 18 of 20 scripted tasks on a local test site.
- **SC-002**: The egress escape suite reaches 0 forbidden destinations.
- **SC-003**: Input-to-screen delay is at most 300 ms p95 on the same machine.
- **SC-004**: Taking control pauses the bot within 1 s, with 0 bot actions while a person holds the lease.
- **SC-005**: Canary secrets and typed input appear in 0 snapshots, traces, logs or model requests.
- **SC-006**: A person watches a task, takes over for a sign-in and hands back, in the shipped local server.

## Assumptions
- Linux containers first, for the local single-owner edition. Untrusted hosted tenants still require 008 (Constitution III).
- Browser plus terminal plus files is the computer for this feature; full desktop apps are 011.
