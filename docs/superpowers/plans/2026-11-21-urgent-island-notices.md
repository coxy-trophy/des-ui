# Urgent Island Notices Implementation Plan

> **For agentic workers:** Implement this plan in the existing T-006 worktree. Do not commit; the owner commits.

**Goal:** Only urgent notification arrivals expand the status island. Ordinary arrivals show a discreet, compact pulsing sender badge.

**Architecture:** Derive arrival urgency from the existing `notify::Notice` passed in `Feed`. Select a separate compact mode for ordinary arrivals, keeping urgent arrivals on the current expanded path. Draw an app-only badge and a low-intensity ring pulse in `island.rs`; do not change notification storage, timing or system notification policy.

**Tech Stack:** Rust, egui, existing `des-ui` shell crate.

**Spec:** `collab/threads/T-006-urgent-notices.md` (shared workspace).

## Global Constraints

- Keep `NAME`-independent; no changes to notification D-Bus policy or toast lifetime.
- Ordinary arrival display includes app identity only; never expose title or body in this compact mode.
- Hover/hold must not expand ordinary arrivals. Click still opens the notification's app.
- Respect reduced motion by keeping a static compact indicator and scheduling no pulse repaints.
- Work only in `~/Locker/desui/worktrees/codex-T-006`, without commits, pushes or system changes.

## Review Focus

- An urgent arrival while music or another item is active still preempts and expands.
- An ordinary arrival never auto-expands, even after dismissing an already-open card; the card must not reopen when the arrival expires.
- Clicking an ordinary arrival still launches its sender action; hover and hold do not expand it.
- Reduced motion disables pulse animation and follow-up repaints.
- Privacy setting and screen recording cannot reveal an ordinary notice's title/body.

---

### Task 1: Add urgency-aware compact arrival mode

**Files:**
- Modify: `shell/src/island.rs`
- Test: `shell/src/island.rs` unit tests

**Interfaces:**
- Consumes: `Feed.arriving: Option<(notify::Notice, f32)>` and `notify::Notice.urgent`.
- Produces: `Facts.urgent_arriving` and `Mode::QuietArriving`.

- [ ] **Step 1: Add failing unit tests** for urgent arrivals selecting `Mode::Arriving`, ordinary arrivals selecting `Mode::QuietArriving` whether or not the old open flag is set, and only urgent mode being hover/hold expandable.
- [ ] **Step 2: Run the focused test and confirm the expected failure.**
- [ ] **Step 3: Implement urgency-aware fact derivation and mode selection in `island.rs`.**
- [ ] **Step 4: Run the focused test and confirm it passes.**

### Task 2: Draw compact pulse and preserve direct click

**Files:**
- Modify: `shell/src/island.rs`
- Test: `shell/src/island.rs` unit tests

- [ ] **Step 1: Add failing tests** for `QuietArriving` size equaling `REST_HEIGHT` and click opening the sender, while its mode is not expanded by hover/hold.
- [ ] **Step 2: Run the focused test and confirm the expected failure.**
- [ ] **Step 3: Draw only initials and app name in compact mode; add a soft ring pulse when animations are enabled and schedule repaints only while it is active.**
- [ ] **Step 4: Add and run tests for compact sizing, click behavior, and the repaint/reduced-motion state rule.**

### Task 3: Verify the shell

- [ ] Run `cargo test -p des-ui --bin des-ui`.
- [ ] Run `cargo test --workspace`.
- [ ] Inspect `git diff` and report that the live shell was not rebuilt/restarted for a visual after-shot unless that becomes possible within the existing desktop test workflow.
