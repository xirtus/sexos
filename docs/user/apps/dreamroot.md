# Dreamroot (Calendar & Clocks)

> **Identity Note**: **Dreamroot** (`apps/calendar`, program `/bin/date`, function key **F8**) is the SexOS calendar, event scheduling, and civil timekeeper application. It shares its name and its Maya calendar core (`dreamroot-core`) with the Dreamroot app (github.com/xirtus/dreamroot). It was called **Date** until 2026-11-29; `date` and `calendar` still open it.

**Dreamroot** provides comprehensive personal time management: multi-view calendars, event scheduling, iCalendar (`.ics`) importing and exporting, CalDAV network synchronization, alarms, timers, and world clocks.

---

## Launching Dreamroot

- **Global Shortcut**: Press **`F8`** to summon the Dreamroot calendar window.
- **From Spindle**:
  ```text
  dreamroot
  run +net dreamroot        # With network grant for CalDAV synchronization
  run date                  # The old name still works
  ```
- **From Voyeur**: Press **`Super+D`**, type `dreamroot` or `calendar`, and press **`Enter`**.

---

## Key Views & Features

Press **`Tab`** in Dreamroot to navigate between views:

### 1. Calendar & Events (Month, Week, Day)
- **Month Grid**: Visual overview of scheduled appointments and meetings.
- **Week & Day Timelines**: Hourly breakdown of daily tasks and time blocks.
- **Navigation**: Use **`Left / Right`** arrows to flip months; press **`T`** to jump immediately back to today.

### 2. Event Creation & iCalendar (`.ics`) Import
- Press **`N`** to schedule a new event: configure title, location, start/end timestamps, and recurrence rules (RRULE).
- Drag any `.ics` invite file from **[Loom](loom.md)** or **[Valentine](../communication-and-sharing.md)** directly into Dreamroot to import appointments automatically.

### 3. CalDAV Synchronization
With a network grant (`+net`), Dreamroot connects to remote CalDAV calendar servers (Nextcloud, Google Calendar, Fastmail, Apple iCloud) over TLS. Event updates sync bidirectionally in the background.

### 4. Alarms, Timers & World Clock
- **Alarms**: Set recurring or one-time alerts with sound chimes routed through **Bell**.
- **Countdown Timers & Stopwatch**: Precision countdowns with desktop notifications.
- **World Clock**: Track concurrent time across multiple international time zones beside the Silk civil clock.
