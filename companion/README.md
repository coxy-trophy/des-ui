# Cursor companion

Configure the companion in **Settings → Companion**. Select the bottom panel’s Chat tab with **Super+J** (desktop) / **Ctrl+Shift+J** (shell), or switch between Files and Chat using its tabs. For direct voice summon use **Super+Ctrl+J** (desktop) / **Ctrl+Shift+U** (shell). All mappings are configurable in Keyboard settings. Enter your OpenAI API key in Settings, apply setup, and enable the companion. With Remember API key securely enabled, the key is stored in the system Secret Service and restored automatically after shell restart. It is never written into ordinary settings or the journal. A locked login keyring may need unlocking. Alternatively, inherit `OPENAI_API_KEY` when starting the shell. Do not paste credentials into the conversation.

The default Responses model is `gpt-5.6-luna`, editable for account access. Voice uses `gpt-live-1` with Responses delegation to that same backend. Both use local conversation, identity and approved memories. The Companion answers to **Des**. Its other preferences can evolve through typed exchanges. The journal is conversational data and cannot grant permissions.

Turn on **Listen for Des** in Companion Settings for hands-free voice. Say “Des, open Files,” “Can you, Des, open Files?” or “Open Files, Des.” The English detector is tuned for Des pronounced like “Dez.” Des listens locally while the desktop is unlocked. When it hears its name, it keeps the words on both sides and sends the complete request to the voice session after a brief pause. Requests up to 20 seconds are buffered in memory. Name detection pauses during lock, authentication, screen capture and active voice. Uncheck **Listen for Des** to stop the local listener. The detector uses the recommended PocketSphinx library and English model.

Turn on **Allow desktop actions** in Companion Settings to open installed apps, focus their windows, move them to a numbered display, list open apps and displays, and set output volume. Ask in Chat or in a fresh voice session. For example, ask “Open Files, move it to display 2, and set the volume to 30%.” DesOS checks each result before proceeding. If a step fails, the Companion reports the completed steps and skips the rest. Use **Stop** in Chat or **Super+Ctrl+Shift+J** to stop the pending steps. An already-started operation can still finish.

**Attach screen** captures the focused display for preview. The capture is resized and kept in memory. It is sent only when you send the Chat message or explicitly choose **Share with voice**. Attachments and terminal explanations are for conversation. After sharing a screen in voice, restart voice before asking for desktop actions again.

Chat supports multiline messages (Shift+Enter inserts a line), copying replies, and stopping a pending reply. The cursor-side voice card shows connection, listening, mute, speaking and remaining time while allowing pointer input to pass through.

At desktop startup a short-lived helper checks the name-listening and social opt-ins. The full companion worker starts for an active opt-in, or on demand for Settings, Chat, voice or the quiet shortcut.

Use **Start / resume voice** to connect and listen. Manually opened voice stays open until stopped, the remaining allowance is exhausted, or the one-hour session cap is reached. Voice opened by name returns to local listening after silence. **Keep talking** keeps the current connection open. **Mute** stops capture for the current voice session and **Stop** closes that session. Conversation context survives a new connection.

The session's available time is reserved from the daily allowance when it starts and reconciled with the provider's final usage when the session closes. If final usage cannot be confirmed, the reservation is retained so an interrupted connection cannot bypass the limit. An open or muted session still consumes billable voice time.

Voice requires Python3, `websocket-client` (`python3-websocket` on Debian/Ubuntu), and PipeWire's `pw-record` / `pw-play`. Text uses Python's standard library. Audio uses the default PipeWire input and output at 24 kHz for manual voice and 16 kHz for voice opened by name. Choose devices in the desktop Sound controls. Raw audio stays in memory. Linux audio helpers exit with the worker.

Daily controls count typed requests and voice starts. Delegated backend responses have separate token costs. Each connection reserves the smaller of the remaining daily allowance and one hour. Confirmed provider usage adjusts the reservation. The interface reports connection state and finalization. A Live session may bill while silent or muted.

Conversation, approved memories, identity versions, usage counters and non-secret settings live under `$XDG_STATE_HOME/des-ui-companion/companion.sqlite3` (fallback `~/.local/state`). The directory is mode 0700 and database mode 0600. History is capped at 200 messages and 96,000 characters; each request selects at most 32 recent messages  /24,000 characters plus bounded identity and approved memories. Memory is capped at 128 entries  /32,000 characters. Only selected context is sent to OpenAI. Saved memories can be edited or forgotten in Settings → Companion. Forgetting a memory does not remove a separately stored conversation message containing that information: use Clear conversation too when desired. Reset identity removes its journal versions; Clear conversation preserves identity and approved memories.

Tests use mocked providers, transports and audio. The user reported that voice works. Paid-provider screen attachment, installed-session focus, acoustic echo/interruption quality, visual acceptance and measured latency still need acceptance testing. Primary WebSocket output has no turn-completed event: quick mode estimates inactivity from audio and delegated work. Headset testing is recommended before judging conversational quality.

Official references (checked 2026-10-23):

- https://developers.openai.com/api/docs/guides/voice-websockets
- https://developers.openai.com/api/docs/guides/live-conversations
- https://developers.openai.com/api/docs/guides/live-delegation
- https://developers.openai.com/api/docs/guides/structured-outputs
- https://developers.openai.com/api/docs/models/gpt-5.6-luna

Connection recovery: voice now reports safe authentication/access, handshake, timeout, dependency, DNS and TLS errors. Reconnect clears stale listening state. The handshake has a ten-second timeout; failures before attempting session.start release the local reserved voice allowance. Account access and live voice still require a real test.

Speaking indication: voice is independent of text Chat. Actual queued output PCM controls a restrained solid-cursor pulse and a pointer-transparent thought caption; reduced motion removes the pulse. Keep is Super+Shift+J; Stop, mute and Quiet retain configurable mappings in Settings. The caption currently uses the primary display; cursor pulsing supports all outputs.
