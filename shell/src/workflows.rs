//! Palette dispatch and explicit saved-session workflows.
use super::*;
impl App {
    pub(super) fn palette_action(&mut self,action:palette::Action){
        match action {
            palette::Action::Launch(entry)=>self.apply_dock_action(dock::Action::Launch(entry)),
            palette::Action::Command(command)=>self.apply_dock_action(dock::Action::Command(command)),
            palette::Action::Settings(section)=>{
                self.launcher.open=false;self.music.open=false;self.notices.open=false;self.power_menu.open=false;
                self.settings.open_at(&self.config,section);self.send(Command::Terminal);
            }
            palette::Action::File(path)=>{
                if self.document_openers.len()<32{self.document_openers.push(apps::open_document(path,self.ctx.clone()));}
                else{self.launcher.fail("Wait for existing document viewers to respond before opening another file.".into());}
            }
            palette::Action::Shortcuts=>{self.launcher.open=false;self.toggle_shortcut_reference();}
            palette::Action::Files=>self.open_files(files::home()),
            palette::Action::Music=>self.toggle_music(),
            palette::Action::Notifications=>self.toggle_notices(),
            palette::Action::Power=>self.toggle_power(),
            palette::Action::Calculator=>{ if !self.calculator.open { self.toggle_calculator(); } },
            palette::Action::Lock=>self.lock_now(),
            palette::Action::Scratchpad=>{self.launcher.open=false;self.scratchpad.toggle();}
            palette::Action::FindTerminal=>{self.launcher.open=false;self.send(Command::Terminal);let i=self.focus_tab();self.tabs[i].open_search();}
            palette::Action::CopyLastOutput=>{self.launcher.open=false;self.copy_last_output();}
            palette::Action::SaveSession=>self.save_session(),
            palette::Action::RestoreSession=>self.restore_session(),
            palette::Action::RunInTerminal(argv)=>self.run_argv(&argv),
            // The palette already put it on the clipboard; this just says so.
            palette::Action::Copy(text)=>{
                // Short answers are shown; clipboard entries are not echoed into the notice history.
                let shown=if text.chars().count()<=80 && !text.contains('\n'){text}else{format!("{} characters",text.chars().count())};
                self.notices.post("Copied",&shown,false);
            }
            palette::Action::Terminate(pid)=>match commands::terminate(pid){
                Ok(())=>self.notices.post("Process asked to end",&format!("SIGTERM sent to process {pid}."),false),
                Err(e)=>self.notices.post("Process not ended",&e,true),
            },
            palette::Action::ClipPin(id,pinned)=>{if let Some(clips)=self.launcher.clipboard(){clips.pin(id,pinned);}}
            palette::Action::ClipRemove(id)=>{if let Some(clips)=self.launcher.clipboard(){clips.remove(id);}}
            palette::Action::ClipClear=>{if let Some(clips)=self.launcher.clipboard(){clips.clear();}self.notices.post("Clipboard history cleared","Nothing copied before now is kept.",false);}
            palette::Action::Unit{name,user,op}=>{
                let outcomes=self.launcher.outcomes();let ctx=self.ctx.clone();
                std::thread::spawn(move ||{
                    let outcome=match commands::act_on_unit(&name,user,op){
                        Ok(())=>("Unit changed".to_string(),format!("{name}: {} done.",op.word()),false),
                        Err(e)=>(format!("Could not {} {name}",op.word()),e,true),
                    };
                    outcomes.lock().unwrap_or_else(|e|e.into_inner()).push(outcome);ctx.request_repaint();
                });
            }
        }
    }
    /// Starts the next waiting file operation, when nothing runs and nothing asks.
    pub(super) fn pump_file_queue(&mut self) {
        while self.file_job.is_none() {
            let transfers::Next::Start(batch, operation) = self.file_work.next() else { break };
            match files::Task::start(operation.clone(), self.ctx.clone()) {
                Ok(task) => { self.file_job = Some(task); self.file_job_batch = batch; },
                Err(error) => {
                    if let Some(browser) = &mut self.files_browser { browser.operation_result(&self.ctx, Err(&error)); }
                    self.file_work.finished(batch, &operation, &Err(error.clone()));
                    self.notices.post("File operation not started", &error, false);
                },
            }
        }
    }
    pub(super) fn pump_file_operations(&mut self, ctx: &egui::Context) {
        let result = self.file_job.as_ref().and_then(files::Task::poll);
        if let Some(result) = result {
            let task = self.file_job.take().unwrap();
            let over = self.file_work.finished(self.file_job_batch, &task.operation, &result);
            match result {
                Ok(completed) => {
                    let source = match &task.operation {
                        file_ops::Operation::CreateFolder { .. } | file_ops::Operation::Compress { .. } | file_ops::Operation::Extract { .. } => None,
                        file_ops::Operation::Rename { source, .. } | file_ops::Operation::Copy { source, .. } |
                        file_ops::Operation::Move { source, .. } | file_ops::Operation::Trash { source } |
                        file_ops::Operation::Restore { source } => Some(source.clone()),
                    };
                    if let (Some(source), Some(clip), false) = (source, self.file_clipboard.as_mut(), completed.skipped) {
                        if let Some(at) = clip.sources.iter().position(|s| *s == source) {
                            match task.operation {
                                file_ops::Operation::Rename { .. } | file_ops::Operation::Restore { .. } => clip.sources[at] = completed.path.clone(),
                                file_ops::Operation::Move { .. } | file_ops::Operation::Trash { .. } => { clip.sources.remove(at); },
                                _ => {},
                            }
                            if clip.sources.is_empty() { self.file_clipboard = None; }
                        }
                    }
                    if let Some(browser) = &mut self.files_browser { browser.operation_result(ctx, Ok(&completed.message)); }
                    if let Some(label) = over.filter(|_| self.files_browser.is_none()) { self.notices.post("Files", &format!("Done: {label}"), false); }
                },
                Err(error) => {
                    if let Some(browser) = &mut self.files_browser { browser.operation_result(ctx, Err(&error)); }
                    self.notices.post("File operation failed", &error, false);
                },
            }
            self.pump_file_queue();
        }
        if self.file_job.is_some() && self.files_browser.is_some() { ctx.request_repaint_after(Duration::from_millis(100)); }
    }
    pub(super) fn open_files(&mut self, path: PathBuf) {
        self.launcher.open = false; self.settings.open = false; self.files_browser = None; self.music.open = false;
        self.notices.open = false; self.power_menu.open = false;
        self.scratchpad.close_now(); self.fs.blur(); self.settings.appearance_editor.reset(&self.config.appearance);
        self.files_browser = Some(files::Window::new(path));
        self.send(Command::Terminal);
    }
    /// Opens a terminal tab running a program with its arguments, no shell between;
    /// the tab closes with the program. With no room for a tab, only a notice.
    pub(super) fn run_argv(&mut self, argv: &[String]) {
        let program = argv.first().map_or("", String::as_str);
        if let Err(error) = self.open_terminal_program(argv) {
            self.notices.post("Could not run program", &format!("{program}: {error}"), true);
        }
    }

    pub(super) fn open_terminal_program(&mut self, argv: &[String]) -> Result<(), String> {
        self.launcher.open = false;
        if self.tabs.len() >= MAX_TABS {
            return Err("Close one of your terminal tabs to make room.".into());
        }
        let cwd = self.tabs.get(self.focus_tab()).and_then(|tab| tab.cwd())
            .unwrap_or_else(|| PathBuf::from("/"));
        let tab = TermTab::spawn_command_managed(argv, &cwd, self.ctx.clone(), self.config.scrollback,
            self.config.keep_terminal_sessions && self.live_terminal_lease.is_some(), term::SessionRole::Tab)
            .map_err(|error| error.to_string())?;
        self.tabs.push(tab);
        self.show_tab(self.tabs.len() - 1);
        self.send(Command::Terminal);
        Ok(())
    }

    pub(super) fn open_companion_terminal(&mut self, id: String) -> Result<(), String> {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let state = std::env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()).map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
            .ok_or("Des terminal storage is unavailable.")?;
        let socket = state.join("des-ui-companion/terminal/tmux.sock");
        let info = socket.symlink_metadata().map_err(|_| "Des has no live terminal server.")?;
        if !info.file_type().is_socket() || info.uid() != rustix::process::getuid().as_raw() {
            return Err("Des terminal storage is unavailable.".into());
        }
        let argv = vec![
            "/usr/bin/env".into(), "-u".into(), "TMUX".into(), "tmux".into(), "-N".into(), "-u".into(),
            "-S".into(), socket.to_string_lossy().into_owned(), "-f".into(), "/dev/null".into(),
            "attach-session".into(), "-d".into(), "-t".into(), format!("={id}"),
        ];
        self.files_browser = None;
        self.settings.open = false;
        self.open_terminal_program(&argv)
    }

    pub(super) fn pump_documents(&mut self){
        let mut browser_errors = Vec::new();
        self.browser_openers.retain(|rx| match rx.try_recv() {
            Ok(Ok(())) => false,
            Ok(Err(error)) => { browser_errors.push(error); false },
            Err(std::sync::mpsc::TryRecvError::Disconnected) => { browser_errors.push("Browser launcher stopped unexpectedly.".into()); false },
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
        });
        let mut links = self.scratchpad.take_links();
        for tab in &mut self.tabs { links.extend(tab.take_links()); }
        for url in links {
            if self.lock.locked { continue; }
            if self.browser_openers.len() < 8 { self.browser_openers.push(apps::open_url(url, self.ctx.clone())); }
            else { browser_errors.push("Wait for the existing browser requests to finish before opening another link.".into()); }
        }
        for error in browser_errors { self.notices.post("Could not open browser", &error, false); }
        let mut errors=Vec::new();
        self.document_openers.retain(|rx|match rx.try_recv(){
            Ok(Ok(()))=>false,Ok(Err(error))=>{errors.push(error);false},
            Err(std::sync::mpsc::TryRecvError::Disconnected)=>{errors.push("Document opener stopped unexpectedly.".into());false},
            Err(std::sync::mpsc::TryRecvError::Empty)=>true,
        });
        for error in errors{self.notices.post("Could not open document",&error,true);}
        for (title,body,urgent) in self.launcher.take_outcomes(){self.notices.post(&title,&body,urgent);}
    }
    /// Checkpoint only identity and layout, and only when they change.
    pub(super) fn checkpoint_live_terminals(&mut self) {
        // A partial reconnect must not erase the layout of still-running work.
        if self.live_terminal_recovery_incomplete { return; }
        let Some(lease) = self.live_terminal_lease.as_ref() else { return; };
        let tabs: Vec<String> = self.tabs.iter().filter_map(|tab| tab.persistent_id.clone()).collect();
        let index = |old: usize| self.tabs.get(old).and_then(|tab| tab.persistent_id.as_ref()).and_then(|id| tabs.iter().position(|live| live == id));
        let active = index(self.active).unwrap_or(0);
        let side = self.side.and_then(index).filter(|side| *side != active);
        let layout = live_terminals::Layout { tabs, active, side, side_focused: self.side_focused && side.is_some(),
            stacked: self.stacked, scratchpad: self.scratchpad.persistent_id().map(str::to_owned) };
        if self.live_terminal_layout.as_ref() == Some(&layout) { return; }
        let result = live_terminals::save_in(lease.directory(), &layout);
        self.live_terminal_layout = Some(layout);
        match result {
            Ok(()) => self.live_terminal_save_failed = false,
            Err(error) if !self.live_terminal_save_failed => {
                self.live_terminal_save_failed = true;
                self.notices.post("Terminal layout not saved", &format!("{error}. Running sessions remain available, but their tab order may not be restored."), false);
            }
            Err(_) => {},
        }
    }

    pub(super) fn save_session(&mut self){
        let home=std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(||PathBuf::from("/"));
        let terminals=session_restore::TerminalLayout {directories:self.tabs.iter().map(|t|t.cwd().unwrap_or_else(||home.clone())).collect(),active:self.active,side:self.side,stacked:self.stacked};
        let state=self.desktop.as_ref().map(|d|d.state.clone()).unwrap_or_default();
        let mut session=session_restore::Session::capture(&state,&apps::scan(),terminals);
        // How each display shared its workspaces, beside where the applications were.
        if let Some(desktop)=self.desktop.as_ref(){session.set_layouts(&desktop.layouts);}
        match session_restore::save(&session){
            Ok(())=>self.notices.post("Session saved","Application placement and terminal folders are ready to restore.",false),
            Err(e)=>self.notices.post("Session not saved",&format!("{e}. Session storage requires a private, user-owned state directory."),true),
        }
    }
    pub(super) fn restore_session(&mut self){
        if self.restore.is_some(){self.notices.post("Restore in progress","Waiting for the applications already requested.",false);return;}
        let session=match session_restore::load(){Ok(s)=>s,Err(e)=>{self.notices.post("Cannot restore session",&format!("Save a session first, or check the saved session file: {e}"),true);return;}};
        let state=self.desktop.as_ref().map(|d|d.state.clone()).unwrap_or_default();
        if !session.apps.is_empty() && !self.desktop.as_ref().is_some_and(|d|d.connected()){
            self.notices.post("Desktop unavailable","Connect to the compositor before restoring application placement.",true);return;
        }
        let entries=apps::scan();
        let mut restore=session_restore::Restore::new(&session,&entries,&state,Instant::now());
        let mut used=std::collections::HashSet::new();let mut mapping=Vec::new();let mut unavailable=0;
        for cwd in session.terminals.directories.iter().take(MAX_TABS){
            if let Some(i)=self.tabs.iter().enumerate().find_map(|(i,t)|(!used.contains(&i)&&t.cwd().as_ref()==Some(cwd)).then_some(i)){used.insert(i);mapping.push(i);continue;}
            if self.tabs.len()>=MAX_TABS || !cwd.is_dir(){unavailable+=1;mapping.push(self.active);continue;}
            match TermTab::spawn_managed(&self.shell,cwd,self.ctx.clone(),self.config.scrollback,self.config.keep_terminal_sessions && self.live_terminal_lease.is_some(),term::SessionRole::Tab){Ok(tab)=>{let i=self.tabs.len();self.tabs.push(tab);used.insert(i);mapping.push(i);},Err(_)=>{unavailable+=1;mapping.push(self.active);}}
        }
        if let Some(&i)=mapping.get(session.terminals.active){self.active=i;}
        self.side=session.terminals.side.and_then(|i|mapping.get(i).copied()).filter(|i|*i!=self.active);
        self.stacked=session.terminals.stacked;self.side_focused=false;
        // Layouts first, so that the placements land in the slots they had.
        for layout in session.layout_commands(){
            if let Some(desktop)=self.desktop.as_mut(){let _=desktop.send(Command::LayoutAt(layout));}
        }
        for place in std::mem::take(&mut restore.placements){
            if let Some(app)=state.apps.get(place.index){self.restore_placements.push_back((place,app.app_id.clone()));}
        }
        for i in std::mem::take(&mut restore.launch){if let Err(e)=apps::launch(&entries[i]){self.notices.post("Application not restored",&format!("{}: {e}",entries[i].name),true);}}
        if !restore.missing.is_empty(){self.notices.post("Applications unavailable",&restore.missing.join(", "),false);}
        if unavailable>0{self.notices.post("Some terminal folders unavailable","Existing terminals were kept; missing folders or the tab limit prevented some restored tabs.",false);}
        self.restore_workspace=self.desktop.as_ref().is_some_and(|d|d.connected()).then_some(session.workspace);
        if !restore.pending() && self.restore_placements.is_empty() && self.restore_workspace.is_none(){self.notices.post("Session restored","Terminal folders have been restored.",false);}
        else{self.restore=Some((restore,entries,Instant::now()));}
    }
    pub(super) fn pump_restore(&mut self){
        if self.lock.locked{return;}
        let Some(state)=self.desktop.as_ref().filter(|d|d.connected()).map(|d|d.state.clone())else{
            if self.restore.as_ref().is_some_and(|(_,_,started)|started.elapsed()>=Duration::from_secs(30)){
                self.restore=None;self.restore_placements.clear();self.restore_workspace=None;self.notices.post("Restore stopped","The compositor did not reconnect within 30 seconds. Try restoring again when connected.",false);
            }
            return;
        };
        let Some((mut restore,entries,started))=self.restore.take()else{return;};
        if started.elapsed()>=Duration::from_secs(30){
            self.restore_placements.clear();self.restore_workspace=None;
            self.notices.post("Restore stopped","Some windows or placement commands could not be completed within 30 seconds. Existing applications and terminals were kept.",false);
            return;
        }
        for place in restore.poll(&state,&entries,Instant::now()){
            if let Some(app)=state.apps.get(place.index){self.restore_placements.push_back((place,app.app_id.clone()));}
        }
        for _ in 0..16 {
            let Some((place,identity))=self.restore_placements.front()else{break;};
            if state.apps.get(place.index).is_none_or(|app| &app.app_id!=identity){self.restore_placements.pop_front();continue;}
            let command=Command::PlaceApp(place.index,place.screen,place.workspace,place.place);
            if self.desktop.as_mut().is_some_and(|d|d.send(command).is_ok()){self.restore_placements.pop_front();}else{break;}
        }
        if !restore.pending() && self.restore_placements.is_empty(){
            if let Some(workspace)=self.restore_workspace {
                if state.workspace==workspace{self.restore_workspace=None;}
                else if let Some(desktop)=&mut self.desktop{let _=desktop.send(Command::Workspace(workspace));}
            }
        }
        if restore.pending() || !self.restore_placements.is_empty() || self.restore_workspace.is_some(){self.restore=Some((restore,entries,started));}
        else if started.elapsed()>=Duration::from_secs(30){self.notices.post("Restore finished with unavailable windows","Some applications did not create a matching window within 30 seconds.",false);}
        else{self.notices.post("Session restored","Applications have been placed in their saved workspaces and displays.",false);}
    }
}
