# Des companion

Configure the companion in **Settings → Companion**. Select the bottom panel’s Chat tab with **Super+J** (desktop) / **Ctrl+Shift+J** (shell), or switch between Files and Chat using its tabs. For direct voice summon use **Super+Ctrl+J** (desktop) / **Ctrl+Shift+U** (shell). All mappings are configurable in Keyboard settings. Enter your OpenAI API key in Settings, apply setup, and enable the companion. With Remember API key securely enabled, the key is stored in the system Secret Service and restored automatically after shell restart. It is never written into ordinary settings or the journal. A locked login keyring may need unlocking. Alternatively, inherit `OPENAI_API_KEY` when starting the shell. Do not paste credentials into the conversation.

The default Responses model is `gpt-5.6-luna`, editable for account access. Voice uses `gpt-live-1` with Responses delegation to that same backend. Both use local conversation, identity and approved memories. The Companion answers to **Des**. Its other preferences can evolve through typed exchanges. The journal is conversational data and cannot grant permissions.

Turn on **Listen for Des** in Companion Settings for hands-free voice. Say “Des, open Files,” “Can you, Des, open Files?” or “Open Files, Des.” The English detector is tuned for Des pronounced like “Dez.” Des listens locally while the desktop is unlocked. When it hears its name, it keeps the words on both sides and sends the complete request to the voice session after a brief pause. Requests up to 20 seconds are buffered in memory. Name detection pauses during lock, authentication, screen capture and active voice. Uncheck **Listen for Des** to stop the local listener. The detector uses the recommended PocketSphinx library and English model.

Turn on **Allow desktop actions** in Companion Settings to open installed apps, focus their windows, move them to a numbered display, list open apps and displays, and set output volume. Ask in Chat or in a fresh voice session. For example, ask “Open Files, move it to display 2, and set the volume to 30%.” DesOS checks each result before proceeding. If a step fails, the Companion reports the completed steps and skips the rest. Use **Stop** in Chat or **Super+Ctrl+Shift+J** to stop the pending steps. An already-started operation can still finish.

### Tool selection

Describe the outcome you want in voice or Chat. Des uses the conversation and
the current tool results to choose actions. Both channels offer the same tools
when the same permissions are active. When adding a capability, register its
description, argument schema and validator in the shared tool catalog, and
connect it to the authorized operation. Des uses these descriptions instead of
requiring dedicated phrases for each action.

### Browser pages

With **Allow desktop actions** on, open a Chromium-based browser from the
DesOS launcher and work in a single visible tab. In Chat or voice, ask Des to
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

At desktop startup a short-lived helper checks the name-listening and social opt-ins. The full companion worker starts for an active opt-in, or on demand for Settings, Chat, voice or the quiet shortcut.

Click **Talk** and begin speaking when the card says **Capturing** or **Listening**. Des keeps your opening words in memory while connecting and sends them after the provider accepts the session. Manually opened voice stays open until you stop it or the provider or connection ends the session. Voice opened by name returns to local listening after silence. **Keep talking** keeps the current connection open. **Mute** stops capture for the current voice session and **Stop** closes that session. Queued replies start playing as they arrive, even if the provider sends them faster than the speakers can play them. If the connection ends normally, Des finishes queued speech and shows **Ended**. Conversation context survives a new connection.

Voice requires Python3, `websocket-client` (`python3-websocket` on Debian/Ubuntu), and PipeWire's `pw-record` / `pw-play`. Text uses Python's standard library. Audio uses the default PipeWire input and output at 24 kHz for manual voice and 16 kHz for voice opened by name. Choose devices in the desktop Sound controls. Raw audio stays in memory. Linux audio helpers exit with the worker.

The daily text request limit applies to chat and proactive text messages. The voice provider manages session duration and billing. A Live session may bill while silent or muted.

Conversation, approved memories, identity versions, usage counters and non-secret settings live under `$XDG_STATE_HOME/des-ui-companion/companion.sqlite3` (fallback `~/.local/state`). The directory is mode 0700 and database mode 0600. History is capped at 200 messages and 96,000 characters; each request selects at most 32 recent messages  /24,000 characters plus bounded identity and approved memories. Memory is capped at 128 entries  /32,000 characters. Only selected context is sent to OpenAI. Saved memories can be edited or forgotten in Settings → Companion. Forgetting a memory does not remove a separately stored conversation message containing that information: use Clear conversation too when desired. Reset identity removes its journal versions; Clear conversation preserves identity and approved memories.

Tests use mocked providers, transports and audio. The user reported that voice works. Paid-provider screen attachment, installed-session focus, acoustic echo/interruption quality, visual acceptance and measured latency still need acceptance testing. Primary WebSocket output has no turn-completed event: quick mode estimates inactivity from audio and delegated work. Headset testing is recommended before judging conversational quality.

Official references (checked 2026-10-23):

- https://developers.openai.com/api/docs/guides/voice-websockets
- https://developers.openai.com/api/docs/guides/live-conversations
- https://developers.openai.com/api/docs/guides/live-delegation
- https://developers.openai.com/api/docs/guides/structured-outputs
- https://developers.openai.com/api/docs/models/gpt-5.6-luna

Connection recovery: voice now reports safe authentication/access, handshake, timeout, dependency, DNS and TLS errors. Reconnect clears stale listening state. The handshake has a ten-second timeout. Account access and live voice still require a real test.

The particle shell reacts to the microphone while Des is listening and to playback while Des is speaking. It stays still when idle or when Reduce motion is enabled. The shortcuts for **Keep**, **Mute**, **Stop** and **Quiet** remain configurable in Settings.
