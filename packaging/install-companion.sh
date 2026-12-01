#!/bin/sh
# Called from the repository root by both installation paths.
set -eu
destination=${1:?Companion installation directory required}
install -d "$destination"
install -m644 \
    companion/service.py companion/voice.py companion/codex_voice.py companion/codex_journal.py companion/wake.py companion/credentials.py \
    companion/desktop.py companion/filesystem.py companion/office_documents.py companion/file_recovery.py \
    companion/projects.py companion/terminal_sessions.py companion/browser_actions.py companion/app_view.py \
    companion/recall.py companion/workspace.py companion/agenda.py companion/personal_apps.py \
    companion/system_actions.py companion/document_text.py companion/spreadsheet_actions.py companion/visual_desktop.py "$destination"
