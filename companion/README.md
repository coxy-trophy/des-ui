# Des companion

Configure the companion in **Settings → Companion**. Select the bottom panel’s Chat tab with **Super+J** (desktop) / **Ctrl+Shift+J** (shell), or switch between Files and Chat using its tabs. For direct voice summon use **Super+Ctrl+J** (desktop) / **Ctrl+Shift+U** (shell). All mappings are configurable in Keyboard settings. Enter your OpenAI API key in Settings, apply setup, and enable the companion. With Remember API key securely enabled, the key is stored in the system Secret Service and restored automatically after shell restart. It is never written into ordinary settings or the journal. A locked login keyring may need unlocking. Alternatively, inherit `OPENAI_API_KEY` when starting the shell. Do not paste credentials into the conversation.

The default Responses model is `gpt-5.6-luna`, editable for account access. Voice uses `gpt-live-1` with Responses delegation to that same backend. Both use local conversation, identity and saved memories. The Companion answers to **Des**. Its other preferences can evolve through typed exchanges. The journal is conversational data and cannot grant permissions.

Turn on **Listen for Des** in Companion Settings for hands-free voice. Say “Des, open Files,” “Can you, Des, open Files?” or “Open Files, Des.” The English detector is tuned for Des pronounced like “Dez.” Des listens locally while the desktop is unlocked. When it hears its name, it keeps the words on both sides and sends the complete request to the voice session after a brief pause. Requests up to 20 seconds are buffered in memory. Name detection pauses during lock, authentication, screen capture and active voice. Uncheck **Listen for Des** to stop the local listener. The detector uses the recommended PocketSphinx library and English model.

Turn on **Allow desktop actions** in Companion Settings to open installed apps, focus their windows, move them to a numbered display, list open apps and displays, and set output volume. Ask in Chat or in a fresh voice session. For example, ask “Open Files, move it to display 2, and set the volume to 30%.” DesOS checks each result before proceeding. If a step fails, the Companion reports the completed steps and skips the rest. Use **Stop** in Chat or **Super+Ctrl+Shift+J** to stop the pending steps. An already-started operation can still finish.

### Tool selection

Describe the outcome you want in voice or Chat. Des uses the conversation and
the current tool results to choose actions. Both channels offer the same tools
when the same permissions are active. When adding a capability, register its
description, argument schema and validator in the shared tool catalog, and
connect it to the authorized operation. Des uses these descriptions instead of
requiring dedicated phrases for each action.

### Talking while Des works

Say “Build my desktop project and have Codex look into the voice timeout.” Des can discover the folder and start independent jobs in the same request. You can talk about a design, ask “How’s the timeout investigation going?” or say “Stop the build and leave the investigation running.” Job topics, folders, keyboard ownership and exit status carry across calls. An ambiguous follow-up gives you a choice between the matching jobs.

For work that depends on an earlier result, say “Build this project, then run its tests if the build passes.” Des can run an ordered sequence of local programs as one background job. Each step records its exit status. A failed or interrupted step leaves the remaining steps unstarted.

Ask “What are you working on?” for the work overview across terminals, registered coding projects and your agenda. Ask “What can you actually do here?” for the current tools and installed helper programs. A terminal process can continue after closing Chat or voice. A reboot ends running processes. The ledger retains their last recorded outcome.

During an eligible live call, Des can tell you when a background job finishes, fails or needs you. She waits for a gap in speech or tool use. Mute and desktop Do Not Disturb suppress spoken updates. The desktop also receives a notice. Settings → Companion shows running terminal commands and lets you stop an individual one.

### Memory, personality and routines

Ask “What did we decide about the accent color?” Des can retrieve related excerpts from the retained conversation and your approved notes. Recall distinguishes what you said, what Des said and what you saved. Use “Remember that I prefer short build updates,” “Correct that preference,” or “Forget that note.” A saved speaking preference applies across Chat and voice. You can also change it in the identity editor in Settings. Clearing Chat, forgetting a saved fact and resetting identity each affect their own records.

Teach a routine in your own words, for example “Save release prep as a routine. First run the project tests, then show me the changelog.” Later, ask “Do release prep.” Des retrieves the steps and carries them out using the tools available to the current request. You can inspect, change or forget a routine. Its name appears under Saved routines in Settings.

### Tasks, reminders, mail and calendar

Des can keep a to-do list and set one-time, daily, weekday or weekly reminders. Ask “Remind me to review the build in twenty minutes,” “Move that reminder to Friday at nine” or “What’s on my list?” Scheduled reminders survive a worker restart and an overdue reminder appears when the desktop next runs. You can cancel a reminder directly in Settings. She can also add an event to the DesOS clock calendar, prepare an iCalendar event for another app or open a prefilled draft in your default mail composer. You send the draft from the mail app.

### Desktop and Linux controls

Ask what is focused, switch workspaces, or ask Des to collapse the System panel and open the left panel. A repeated request leaves each panel in its requested state. Des can look up your actual shortcut bindings and invoke desktop actions by name, even after you remap the keys. A shortcut's scope tells Des whether the desktop, shell or app handles it.

Des can find accessible controls in the focused native application and use them to draft or append text, activate a button, select an item, change a checkbox or scroll. She checks the app, window and control again before acting. Drafting leaves the text unsent. Des verifies the resulting text or selection when the app exposes it. The ChatGPT keyboard path supports a single printable line of up to 1,500 UTF-8 bytes and characters in the Unicode Basic Multilingual Plane. Standard native editors can support multiline text and emoji through their accessibility interfaces.

**Visual desktop control.** Turn on **Share screen for visual control** in **Settings → Companion** to let Des use a picture when a task needs one. The selected display is shared with your conversation provider for that request. Des can observe a display, point, click, right-click, double-click, drag, scroll and navigate with the keyboard. In a focused app she can also use its shortcuts, such as Ctrl+S to save or Ctrl+Z to undo. She resolves each key on your active keyboard layout and checks the app’s visible window before pressing it. Each gesture requires a fresh observation within the same request. Afterward she can look again to verify the result. Desktop pictures stay out of the saved Chat transcript. The shell masks its terminal area and suspends visual control during authentication or on private surfaces.

Des can check memory, CPU load, disk space, audio, battery, connectivity, brightness, power profile, the clock, media players and services. She can list installed software and locally cached updates, inspect audio devices and display connectors, control playback, mute output, change brightness and power profile, and start, stop or restart a named installed service. She can also switch the Wi-Fi radio or connect a saved Wi-Fi profile. If the change interrupts voice, ask for its status after reconnecting. System service and time-zone changes use Linux's native authorization. When Linux asks for a password, use the system dialog. You can ask Des for the result when you return. The companion runs as your signed-in account. User services, system services and root-owned files keep their normal Linux permissions.

### Browser pages

With **Allow desktop actions** on, open a Chromium-based browser from the
DesOS launcher and name the tab you want. Des can list or switch tabs, open an explicit HTTP(S) address in the default browser, and verify the selected document. In Chat or voice, ask Des to
read the page, follow a labeled link, expand details, change a checkbox or list
selection, or fill an ordinary field with single-line text. Des uses the page’s
accessible controls and checks the resulting field values. The same tool can
find the right attachment control and confirm the selected filename in a draft.

Matching web text, labels and the page title are shared with the conversation
provider as tool results. Keep logins, payments, or final submission in your
control. Literal text entry uses the DesOS Wayland keyboard and supports
single-line text up to 1,500 UTF-8 bytes in the basic Unicode plane.

An existing browser process may need to be fully quit and reopened from the
launcher once to expose its page through Linux accessibility. The browser must
use the Wayland file chooser portal. An inaccessible or ambiguous page is
reported before Des selects a file.

### File access and background work

With **Allow desktop actions** enabled, Des can find files and folders by name,
type, modification date or text contents, and open or reveal a file in Files.
It can create folders and text files, copy or move groups of items, and rename
files and folders. Move items to desktop Trash, restore them by name, or ask Des
to undo its last move or rename. These operations run under the signed-in Linux
account and keep existing destinations intact if a name is taken.
Start a fresh voice call to use newly enabled tools.

Des can read and edit UTF-8 text and replace text within a paragraph or heading
in existing Word DOCX and OpenDocument ODT files. Document edits preserve
surrounding formatting and leave other package contents intact. Credential
locations and system devices are excluded. When you ask Des to read a file,
the relevant excerpt goes to the conversation provider.

For a saved XLSX, CSV or TSV, ask about a sheet or range or change an existing literal cell. Des checks its previous value before writing. XLSX formula reads show the expression. Des clears stale formula caches across worksheets after editing. A data-only reader shows an empty result until a spreadsheet app recalculates. Direct edits leave formula cells, merged cells, array or data-table formulas, external links, signed workbooks and active editor locks to the spreadsheet app.

Ask Des to read a specific PDF page or read printed English text in a PNG or JPEG. PDF extraction needs Poppler. Image recognition needs Tesseract and English language data. Text is extracted locally, and the excerpt used in the conversation goes to the provider.

Project registration is optional for file access. To use background Codex jobs,
open **Settings → Companion → Projects** and register a Git checkout.

Codex needs to be installed and signed in. Each job starts in its own worktree
from the project's last commit, and edits stay there for review. Open it from
**Background jobs** in Companion Settings. Coding commands run with a project-scoped
filesystem profile and command network access disabled.

Try “Des, fix the voice tests in DesOS,” then “Also check the timeout.”
Des remembers the current job across voice calls and shell restarts. When the
request could fit several jobs, Des asks which work you meant. Completion and
failure appear as desktop notifications. Ask about progress or say “Stop that
job” to control it. Closing the voice conversation leaves the background job
running. Conversation history can resume after a reboot and running processes
will have stopped.

### Des terminals

With **Allow desktop actions** enabled, say “Run the tests in my API project”
or “Start a Claude Code session for the logging change.” Des can find a named
folder and run a command or the installed Codex or Claude Code CLI in a
Des-owned tmux terminal. New tasks can have independent terminals. Say
“How did the tests go?”, “Show me that terminal”, “Hand it back to Des”, or
“Stop that build”. For a coding follow-up, describe the next change in the
same conversation. The coding CLI keeps its own conversation in the live
terminal.

Closing voice or Chat leaves a running job alone. Des reports recognized
interactive prompts and failed commands as desktop notifications. Takeover
opens a native tab and gives you control of that terminal. Handback detaches the
tab and returns control to Des. Use the live tab for logins and approvals.
If the terminal server ends, Des keeps the command record so a command with an
uncertain result is never silently re-run.

**Attach screen** captures the focused display for preview. The capture is resized and kept in memory. It is sent only when you send the Chat message or explicitly choose **Share with voice**. Attachments and terminal explanations are for conversation. After sharing a screen in voice, restart voice before asking for desktop actions again.

Chat supports multiline messages (Shift+Enter inserts a line), copying replies, and stopping a pending reply. The Des card on the right panel’s **System** tab shows voice status and a particle shell. Voice transcripts appear in the bottom Chat.

At login a short-lived helper checks for an enabled background feature, registered work, active terminals or reminders. The Companion worker also starts on demand for Settings, Chat, voice or the quiet shortcut.

Click **Talk** and begin speaking when the card says **Capturing** or **Listening**. Des keeps your opening words in memory while connecting and sends them after the provider accepts the session. Manually opened voice stays open until you stop it or the provider or connection ends the session. Voice opened by name returns to local listening after silence. **Keep talking** keeps the current connection open. **Mute** stops capture for the current voice session and **Stop** closes that session. Queued replies start playing as they arrive, even if the provider sends them faster than the speakers can play them. If the connection ends normally, Des finishes queued speech and shows **Ended**. Conversation context survives a new connection.

Choose **Voice provider** in Companion Settings. Existing installations use **OpenAI API · GPT-Live**. **Codex · ChatGPT sign-in** uses the Codex CLI's experimental V3 WebRTC transport (tested with 0.169.0). Sign in using `codex login` and select ChatGPT. The worker uses the `python3-aiortc` and `bubblewrap` packages. Choose a **Speaking voice**, or leave the provider default. Des checks the available voices at startup when a voice was selected. If that sound is retired, Des uses the provider's current default.

Talk and Listen for Des use the saved provider. Both share Des's conversation history, speaking preferences and journal settings. Both providers offer the same Des desktop tools under the existing permissions. Codex voice routes spoken requests through Des. Its signaling agent exits before the microphone connects. Shared pictures are inspected with a separate read-only request using the same sign-in. Chat continues to use the configured API key. A failed Codex connection reports an error in the panel. Provider usage and limits depend on the account.

API voice requires Python3, `websocket-client` (`python3-websocket` on Debian/Ubuntu), and PipeWire's `pw-record` / `pw-play`. Text uses Python's standard library. Audio uses the default PipeWire input and output at 24 kHz for manual voice and 16 kHz for voice opened by name. Choose devices in the desktop Sound controls. Raw audio stays in memory. Linux audio helpers exit with the worker.

### Automatic memory

Turn on **Remember useful details automatically** in **Settings → Companion**, or ask Des to turn automatic memory on or off. An explicit preference to remember details automatically that you already saved as a note can enable it on upgrade. The setting takes precedence thereafter.

You can describe this in your own words. When the conversation model proposes a change and the phrasing needs interpretation, Des checks that one utterance in isolation. If the intention is unclear, Des leaves the setting as it was. The extra check counts toward the daily text limit in Chat.

With this enabled, Des can use an additional request to the configured model to identify enduring everyday preferences, work habits and project decisions in your own words. Each check receives one eligible conversational turn and runs in the background. Des saves matching complete sentences locally. Settings labels each automatic note **From Chat** or **From voice**. You can correct or forget it there or in conversation. Turning the setting off stops new automatic notes and discards pending results. Existing notes stay available for review.

Shared screens, attachments, terminal explains and assistant replies do not supply automatic memories. Local checks skip likely private material and off-the-record requests. The model also checks for sensitive and temporary details. Transcribed speech needs recent microphone activity. An incomplete turn, a busy queue, a full journal or an unavailable provider can leave a detail unsaved.

The daily text request limit applies to Chat, proactive text messages and automatic memory checks for Chat. The voice provider manages session duration and billing. A Live session may bill while silent or muted.

Conversation, saved memories, identity versions, usage counters and non-secret settings live under `$XDG_STATE_HOME/des-ui-companion/companion.sqlite3` (fallback `~/.local/state`). The directory is mode 0700 and database mode 0600. History is capped at 200 messages and 96,000 characters; each request selects at most 32 recent messages / 24,000 characters. Des can also retrieve relevant older excerpts within the retained history and include bounded identity and saved notes. Memory is capped at 128 entries  /32,000 characters. Only selected context is sent to OpenAI. Saved memories can be edited or forgotten in Settings → Companion. Forgetting a memory does not remove a separately stored conversation message containing that information: use Clear conversation too when desired. Reset identity removes its journal versions; Clear conversation preserves identity and saved memories.

Tests use mocked providers, transports and audio. The user reported that voice works. Paid-provider screen attachment, installed-session focus, acoustic echo/interruption quality, visual acceptance and measured latency still need acceptance testing. Primary WebSocket output has no turn-completed event: quick mode estimates inactivity from audio and delegated work. Headset testing is recommended before judging conversational quality.

Official references (checked 2026-10-23):

- https://developers.openai.com/api/docs/guides/voice-websockets
- https://developers.openai.com/api/docs/guides/live-conversations
- https://developers.openai.com/api/docs/guides/live-delegation
- https://developers.openai.com/api/docs/guides/structured-outputs
- https://developers.openai.com/api/docs/models/gpt-5.6-luna

Connection recovery: voice now reports safe authentication/access, handshake, timeout, dependency, DNS and TLS errors. Reconnect clears stale listening state. The handshake has a ten-second timeout. Account access and live voice still require a real test.

The particle shell reacts to the microphone while Des is listening and to playback while Des is speaking. It stays still when idle or when Reduce motion is enabled. The shortcuts for **Keep**, **Mute**, **Stop** and **Quiet** remain configurable in Settings.
