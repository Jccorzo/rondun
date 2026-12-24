-- The tables of a store that every release from 0.1.1 to 0.2.19 opened in turn, as each of them
-- wrote them: a table that no later version made again has the words of its day in its CHECKs.
-- Version 27. The test `a_store_that_every_release_opened_has_the_tables_of_a_new_one` moves it on.
CREATE TABLE machine (
  one INTEGER PRIMARY KEY CHECK (one = 1),
  id TEXT NOT NULL,
  hardware_id TEXT,
  name TEXT NOT NULL DEFAULT ''
) STRICT;
CREATE TABLE repositories (
  id TEXT PRIMARY KEY,
  root_key TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  watching TEXT NOT NULL DEFAULT 'on' CHECK (watching IN ('on','off')),
  home TEXT NOT NULL DEFAULT 'machine' CHECK (home IN ('machine','joining','team','leaving')),
  team_id TEXT,
  team_repository_id TEXT,
  overlap TEXT NOT NULL DEFAULT 'warn' CHECK (overlap IN ('warn','block')),
  lease_ms INTEGER NOT NULL DEFAULT 900000,
  idle_ms INTEGER NOT NULL DEFAULT 7200000,
  version INTEGER NOT NULL DEFAULT 1, placing INTEGER NOT NULL DEFAULT 0
  CHECK (placing IN (0, 1)), team_copy TEXT
  CHECK (team_copy IS NULL OR json_valid(team_copy)), team_copy_answer TEXT CHECK (team_copy_answer IS NULL OR team_copy_answer IN ('team','machine')),
  CHECK ((home = 'machine') = (team_id IS NULL))
) STRICT;
CREATE TABLE items (
  id TEXT PRIMARY KEY,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  source TEXT NOT NULL CHECK (source IN ('github','local')),
  number INTEGER,
  title TEXT NOT NULL CHECK (length(CAST(title AS BLOB)) BETWEEN 1 AND 512),
  tracker_state TEXT NOT NULL DEFAULT 'open' CHECK (tracker_state IN ('open','closed','gone')),
  tracker_updated_at INTEGER,
  intake TEXT NOT NULL DEFAULT 'open' CHECK (intake IN ('open','held')),
  version INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL,
  -- The session that started it, for work without a ticket.
  started_by TEXT REFERENCES sessions ON DELETE SET NULL,
  CHECK ((source = 'github') = (number IS NOT NULL)),
  CHECK ((source = 'github') = (tracker_updated_at IS NOT NULL)),
  UNIQUE (repository_id, number)
) STRICT;
CREATE TABLE pull_requests (
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  number INTEGER NOT NULL,
  item_id TEXT REFERENCES items ON DELETE SET NULL,
  state TEXT NOT NULL CHECK (state IN ('draft','open','merged','closed')),
  head_sha TEXT NOT NULL,
  github_updated_at INTEGER NOT NULL,
  PRIMARY KEY (repository_id, number)
) STRICT;
CREATE TABLE claims (
  id TEXT PRIMARY KEY,
  item_id TEXT NOT NULL REFERENCES items ON DELETE CASCADE,
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  state TEXT NOT NULL DEFAULT 'held' CHECK (state IN ('held','released','expired','taken_over')),
  lease_until INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  ended_at INTEGER,
  paths_version INTEGER NOT NULL DEFAULT 1,
  CHECK ((state = 'held') = (ended_at IS NULL))
) STRICT;
CREATE UNIQUE INDEX claims_one_per_item ON claims (item_id) WHERE state = 'held';
CREATE UNIQUE INDEX claims_one_per_session ON claims (session_id) WHERE state = 'held';
CREATE TABLE touches (
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  path TEXT NOT NULL,
  first_at INTEGER NOT NULL,
  last_at INTEGER NOT NULL,
  PRIMARY KEY (session_id, path)
) STRICT;
CREATE TABLE prompts (
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  seq INTEGER NOT NULL,
  at INTEGER NOT NULL,
  text TEXT NOT NULL,
  PRIMARY KEY (session_id, seq)
) STRICT;
CREATE TABLE applied_keys (
  key TEXT PRIMARY KEY,
  at INTEGER NOT NULL
) STRICT;
CREATE TABLE outbox (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  -- A resend carries the same id and gets the same answer.
  change_id TEXT NOT NULL UNIQUE,
  kind TEXT NOT NULL CHECK (kind IN ('join','change','request')),
  entity TEXT NOT NULL,
  body TEXT NOT NULL,
  at INTEGER NOT NULL,
  -- Part of the list the person confirmed when joining.
  from_join INTEGER NOT NULL DEFAULT 0 CHECK (from_join IN (0, 1)),
  upload TEXT NOT NULL DEFAULT 'pending' CHECK (upload IN ('pending','accepted','refused')),
  answer TEXT,
  CHECK ((upload = 'refused') = (answer IS NOT NULL))
) STRICT;
CREATE INDEX outbox_entity ON outbox (entity, seq);
CREATE TABLE join_mappings (
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  local_id TEXT NOT NULL,
  shared_id TEXT NOT NULL,
  PRIMARY KEY (repository_id, local_id)
) STRICT;
CREATE TABLE team_copies (
  repository_id TEXT PRIMARY KEY REFERENCES repositories ON DELETE CASCADE,
  last_seq INTEGER NOT NULL CHECK (last_seq >= 0),
  as_of INTEGER NOT NULL,
  board TEXT NOT NULL
, messages_seq INTEGER NOT NULL DEFAULT -1, messages_as_of INTEGER NOT NULL DEFAULT 0) STRICT;
CREATE TABLE "takeovers" (
  id TEXT PRIMARY KEY,
  item_id TEXT NOT NULL REFERENCES items ON DELETE CASCADE,
  -- The session the work comes from: this machine's, or (on_server = 1) any of the team's.
  from_session TEXT NOT NULL,
  -- 1: the team server made the offer and decides its moves; this machine keeps a copy and
  -- sends its accept and confirm through the outbox. 0: made and decided on this machine.
  on_server INTEGER NOT NULL DEFAULT 0 CHECK (on_server IN (0, 1)),
  reason TEXT NOT NULL CHECK (reason IN ('person','limit','expired')),
  state TEXT NOT NULL CHECK (state IN ('offered','accepted','confirmed','cancelled')),
  to_session TEXT REFERENCES sessions ON DELETE CASCADE,
  -- The checkpoint it continues from, fixed when accepted.
  from_seq INTEGER,
  -- What the new session restated, as JSON: exactly when confirmed.
  restated TEXT,
  offered_at INTEGER NOT NULL,
  offered_until INTEGER NOT NULL, stop_old TEXT NOT NULL DEFAULT 'none' CHECK (stop_old IN ('none','pending','done','gone')), tests_seen_at INTEGER, accepted_at INTEGER, tests_offset INTEGER CHECK(tests_offset >= 0), tests_path TEXT, grok_desktop INTEGER NOT NULL DEFAULT 0 CHECK(grok_desktop IN (0,1)),
  CHECK ((state IN ('accepted','confirmed')) = (to_session IS NOT NULL)),
  CHECK ((state = 'confirmed') = (restated IS NOT NULL)),
  CHECK (to_session IS NULL OR to_session <> from_session)
) STRICT;
CREATE UNIQUE INDEX takeovers_one_offer ON takeovers (item_id) WHERE state = 'offered';
CREATE INDEX takeovers_to ON takeovers (to_session);
CREATE TABLE checkouts (
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  folder TEXT NOT NULL CHECK (length(folder) > 0),
  first_seen_at INTEGER NOT NULL,
  last_seen_at INTEGER NOT NULL CHECK (last_seen_at >= first_seen_at),
  PRIMARY KEY (repository_id, folder)
) STRICT;
CREATE TABLE tool_processes (
  session_id TEXT PRIMARY KEY REFERENCES sessions ON DELETE CASCADE,
  pid INTEGER NOT NULL CHECK (pid > 1),
  started INTEGER NOT NULL,
  seen_at INTEGER NOT NULL
) STRICT;
CREATE INDEX tool_processes_pid ON tool_processes (pid, started);
CREATE TABLE projects (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL CHECK (length(name) > 0),
  home TEXT NOT NULL DEFAULT 'machine' CHECK (home IN ('machine','joining','team','leaving')),
  team_id TEXT,
  follow TEXT NOT NULL DEFAULT 'on' CHECK (follow IN ('on','off')),
  -- 1: this machine reaches the project only through shortcuts. Its files are pulled, never
  -- sent.
  read_only INTEGER NOT NULL DEFAULT 0 CHECK (read_only IN (0, 1)),
  -- The folder: a name under the projects folder, or a full path (a cloud sandbox).
  folder TEXT NOT NULL UNIQUE CHECK (length(folder) > 0),
  folder_state TEXT NOT NULL DEFAULT 'ok' CHECK (folder_state IN ('ok','missing','many_missing')),
  -- The server's change number this machine is current to. Only moves forward.
  cursor INTEGER NOT NULL DEFAULT 0 CHECK (cursor >= 0),
  last_scan_at INTEGER,
  last_sync_at INTEGER,
  -- Why sending stopped for the whole project (the server's refusal, as JSON); NULL: running.
  stopped TEXT CHECK (stopped IS NULL OR json_valid(stopped)), share_refused TEXT
       CHECK (share_refused IS NULL OR json_valid(share_refused)), bucket INTEGER NOT NULL DEFAULT 0 CHECK (bucket IN (0, 1)),
  CHECK ((home = 'machine') = (team_id IS NULL))
) STRICT;
CREATE TABLE project_repositories (
  repository_id TEXT PRIMARY KEY REFERENCES repositories ON DELETE CASCADE,
  project_id TEXT NOT NULL REFERENCES projects ON DELETE CASCADE
) STRICT;
CREATE INDEX project_repositories_project ON project_repositories (project_id);
CREATE TABLE project_shortcuts (
  id TEXT PRIMARY KEY,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  source_project_id TEXT NOT NULL,
  source_name TEXT NOT NULL,
  prefix TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active','removed')),
  -- For a team repository: the server's last answer. Always 1 for a local one.
  maker_is_member INTEGER NOT NULL DEFAULT 1 CHECK (maker_is_member IN (0, 1)),
  source_live INTEGER NOT NULL DEFAULT 1 CHECK (source_live IN (0, 1))
) STRICT;
CREATE UNIQUE INDEX project_shortcuts_one ON project_shortcuts
  (repository_id, source_project_id, prefix) WHERE state = 'active';
CREATE TABLE project_file_versions (
  file_id TEXT NOT NULL REFERENCES project_files ON DELETE CASCADE,
  n INTEGER NOT NULL CHECK (n > 0),
  kind TEXT NOT NULL CHECK (kind IN ('write','delete','restore')),
  sha256 TEXT, size INTEGER,
  executable INTEGER NOT NULL DEFAULT 0 CHECK (executable IN (0, 1)),
  at INTEGER NOT NULL,
  made_by TEXT NOT NULL CHECK (made_by IN ('folder','tool','plan','team')),
  session_id TEXT,
  -- The server's number for this content, once known.
  server_version INTEGER,
  PRIMARY KEY (file_id, n),
  CHECK ((kind = 'delete') = (sha256 IS NULL)),
  CHECK ((sha256 IS NULL) = (size IS NULL))
) STRICT;
CREATE TABLE teams (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL CHECK (length(name) > 0),
  role TEXT NOT NULL CHECK (role IN ('owner','admin','member')),
  is_personal INTEGER NOT NULL DEFAULT 0 CHECK (is_personal IN (0, 1)),
  updated_at INTEGER NOT NULL
, cloud TEXT CHECK (cloud IS NULL OR json_valid(cloud))) STRICT;
CREATE TABLE session_project_access (
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  project_id TEXT NOT NULL REFERENCES projects ON DELETE CASCADE,
  path TEXT NOT NULL CHECK (length(path) > 0),
  access TEXT NOT NULL CHECK (access IN ('read', 'write')),
  source TEXT NOT NULL CHECK (length(source) > 0),
  at INTEGER NOT NULL,
  PRIMARY KEY (session_id, project_id, path, access)
) STRICT;
CREATE INDEX session_project_access_session
  ON session_project_access (session_id, at DESC);
CREATE TABLE stops (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  source_seq INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('limit','billing','error','lease')),
  state TEXT NOT NULL CHECK (state IN ('open','continued','resumed','dropped')),
  stopped_at INTEGER NOT NULL,
  notified_at INTEGER,
  ended_at INTEGER,
  takeover_id TEXT REFERENCES takeovers,
  CHECK ((state = 'open') = (ended_at IS NULL)),
  CHECK ((state = 'continued') = (takeover_id IS NOT NULL)),
  UNIQUE(session_id, source_seq)
) STRICT;
CREATE UNIQUE INDEX stops_one_open ON stops(session_id) WHERE state = 'open';
CREATE TABLE tallies (
  week TEXT NOT NULL,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK (kind IN ('kept_uncommitted','edit_warning','loop_warning','loop_paused','restated_right','restated_partly','restated_wrong')),
  n INTEGER NOT NULL CHECK(n >= 0),
  PRIMARY KEY(week, repository_id, kind)
) STRICT;
CREATE TABLE machine_settings (
  id INTEGER PRIMARY KEY CHECK (id=1),
  continue_with TEXT NOT NULL CHECK (continue_with IN ('ask','claude-code','antigravity','cursor','codex')),
  team_features TEXT NOT NULL CHECK (team_features IN ('off','on')),
  share_counts TEXT NOT NULL CHECK (share_counts IN ('off','on')),
  pilot_phase TEXT NOT NULL CHECK (pilot_phase IN ('none','baseline','continue')),
  version INTEGER NOT NULL CHECK(version>=0)
, pilot_id TEXT
  CHECK (pilot_id IS NULL OR length(pilot_id) = 36)
  CHECK (pilot_id IS NOT NULL OR (share_counts = 'off' AND pilot_phase = 'none')), new_repositories TEXT NOT NULL DEFAULT 'cloud'
  CHECK (new_repositories IN ('cloud','machine'))) STRICT;
CREATE TABLE loop_watch(
    session_id TEXT PRIMARY KEY REFERENCES sessions ON DELETE CASCADE,
    transcript_offset INTEGER NOT NULL DEFAULT 0 CHECK(transcript_offset>=0),
    failing_fingerprint BLOB CHECK(length(failing_fingerprint)=32),
    failing_repeats INTEGER NOT NULL DEFAULT 0 CHECK(failing_repeats>=0),
    command_fingerprint BLOB CHECK(length(command_fingerprint)=32),
    command_repeats INTEGER NOT NULL DEFAULT 0 CHECK(command_repeats>=0),
    tool_calls_since_change INTEGER NOT NULL DEFAULT 0 CHECK(tool_calls_since_change>=0),
    last_change_at INTEGER NOT NULL,
    last_tool_at INTEGER,
    state TEXT NOT NULL DEFAULT 'clear' CHECK (state IN ('clear','warned','dismissed','pausing','paused')),
    warned_at INTEGER,
    pause_pid INTEGER,
    pause_started INTEGER, folder TEXT CHECK (folder IS NULL OR length(folder) > 0), tool_fingerprint BLOB CHECK(length(tool_fingerprint)=32), tool_repeats INTEGER NOT NULL DEFAULT 0 CHECK(tool_repeats>=0),
    CHECK((pause_pid IS NULL)=(pause_started IS NULL)),
    CHECK(pause_pid IS NULL OR state IN ('pausing','paused')),
    CHECK((state!='clear')=(warned_at IS NOT NULL))
) STRICT;
CREATE TABLE pilot_sends (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  pilot_id TEXT NOT NULL CHECK (length(pilot_id) = 36),
  kind TEXT NOT NULL CHECK (kind IN ('counts', 'forget')),
  week TEXT,
  -- The numbers, as JSON; an empty object for a forget.
  counts TEXT NOT NULL,
  made_at INTEGER NOT NULL,
  sent_at INTEGER,
  CHECK ((kind = 'counts') = (week IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX pilot_sends_week ON pilot_sends (pilot_id, week) WHERE kind = 'counts';
CREATE UNIQUE INDEX pilot_sends_forget ON pilot_sends (pilot_id) WHERE kind = 'forget';
CREATE TABLE week_sends (
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  week TEXT NOT NULL,
  counts TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (repository_id, week)
) STRICT;
CREATE TABLE restatement_grades (
  takeover_id TEXT PRIMARY KEY REFERENCES takeovers ON DELETE CASCADE,
  grade TEXT NOT NULL CHECK (grade IN ('right','partly','wrong')),
  at INTEGER NOT NULL
) STRICT;
CREATE TABLE "claim_paths" (
  claim_id TEXT NOT NULL REFERENCES claims ON DELETE CASCADE,
  path TEXT NOT NULL CHECK (
    length(CAST(path AS BLOB)) BETWEEN 1 AND 1024
    AND substr(path, 1, 1) <> '/' AND instr(path, '*') = 0
    AND path <> '..' AND substr(path, 1, 3) <> '../' AND substr(path, -3) <> '/..'
    AND instr(path, '/../') = 0
    AND instr(path, char(92)) = 0 AND NOT (substr(path, 2, 1) = ':')),
  mode TEXT NOT NULL CHECK (mode IN ('shared','exclusive')),
  PRIMARY KEY (claim_id, path)
) STRICT;
CREATE TABLE moves (
  id TEXT PRIMARY KEY,
  from_team TEXT NOT NULL CHECK (length(from_team) > 0),
  to_team TEXT NOT NULL CHECK (length(to_team) > 0 AND to_team <> from_team),
  history TEXT NOT NULL CHECK (history IN ('from_now','all')),
  -- New names for projects whose name the target has: `api::requests::ProjectName`, JSON.
  project_names TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(project_names)),
  upload TEXT NOT NULL DEFAULT 'pending' CHECK (upload IN ('pending','accepted','refused')),
  -- The server's refusal (`api::ErrorBody`, JSON).
  answer TEXT CHECK (answer IS NULL OR json_valid(answer)),
  at INTEGER NOT NULL,
  settled_at INTEGER,
  CHECK ((upload = 'refused') = (answer IS NOT NULL))
) STRICT;
CREATE TABLE move_repositories (
  move_id TEXT NOT NULL REFERENCES moves ON DELETE CASCADE,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  PRIMARY KEY (move_id, repository_id)
) STRICT;
CREATE INDEX move_repositories_repository ON move_repositories (repository_id);
CREATE TABLE join_sessions (
  session_id TEXT PRIMARY KEY REFERENCES sessions ON DELETE CASCADE,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  carried INTEGER NOT NULL CHECK (carried IN (0, 1))
) STRICT;
CREATE TABLE "asides" (
    card TEXT NOT NULL CHECK (card IN ('stopped','take_over','plan_to_approve','two_versions','share_offer','your_turn','team_has_it')),
    subject TEXT NOT NULL CHECK (subject <> ''),
    mark TEXT NOT NULL,
    until INTEGER,
    at INTEGER NOT NULL,
    PRIMARY KEY (card, subject)
);
CREATE TABLE file_transfers (
  file_id TEXT PRIMARY KEY REFERENCES project_files ON DELETE CASCADE,
  direction TEXT NOT NULL CHECK (direction IN ('sending','getting')),
  -- The version fetched; 0 for a file being sent.
  version INTEGER NOT NULL CHECK (version >= 0),
  sha256 TEXT NOT NULL,
  total_bytes INTEGER NOT NULL CHECK (total_bytes >= 0),
  done_bytes INTEGER NOT NULL DEFAULT 0 CHECK (done_bytes >= 0 AND done_bytes <= total_bytes),
  started_at INTEGER NOT NULL
) STRICT;
CREATE TABLE files_settings (
  one INTEGER PRIMARY KEY CHECK (one = 1),
  fetch_up_to INTEGER NOT NULL CHECK (fetch_up_to BETWEEN 1048576 AND 5368709120),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1)
) STRICT;
CREATE TABLE "project_files" (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects ON DELETE CASCADE,
  path TEXT NOT NULL CHECK (length(path) > 0),
  path_key TEXT NOT NULL,
  personal INTEGER NOT NULL CHECK (personal IN (0, 1)),
  -- What the last scan found on disk. A file over 1 MiB is read too (its bytes are not kept);
  -- only one held back as too large is present without a hash.
  disk TEXT NOT NULL CHECK (disk IN ('present','gone')),
  disk_sha256 TEXT, disk_size INTEGER, disk_mtime_ns INTEGER,
  executable INTEGER NOT NULL DEFAULT 0 CHECK (executable IN (0, 1)),
  base_version INTEGER NOT NULL DEFAULT 0 CHECK (base_version >= 0),
  base_sha256 TEXT,
  base_deleted INTEGER NOT NULL DEFAULT 0 CHECK (base_deleted IN (0, 1)),
  head_version INTEGER NOT NULL DEFAULT 0 CHECK (head_version >= base_version),
  head_deleted INTEGER NOT NULL DEFAULT 0 CHECK (head_deleted IN (0, 1)),
  head_sha256 TEXT,
  sync TEXT NOT NULL DEFAULT 'pending' CHECK (sync IN ('pending','synced','held_back','refused','conflict')),
  held TEXT CHECK (held IS NULL OR held IN ('secret','secret_file','too_large','bad_name','read_only','over_top','ask_to_send')),
  answer TEXT CHECK (answer IS NULL OR json_valid(answer)),
  write_id TEXT, write_sha256 TEXT, write_base INTEGER, write_executable INTEGER
    CHECK (write_executable IS NULL OR write_executable IN (0, 1)),
  conflict_of TEXT,
  plan_of_session TEXT UNIQUE,
  changed_at INTEGER NOT NULL,
  plan_item TEXT,
  plan_item_sha256 TEXT CHECK (plan_item_sha256 IS NOT NULL OR plan_item IS NULL),
  -- For a file whose newest version is in the bucket: whether it is in the folder.
  presence TEXT CHECK (presence IS NULL OR presence IN ('here','not_here','coming','going')),
  -- What the team's newest version is, as the server said.
  head_size INTEGER CHECK (head_size IS NULL OR head_size >= 0),
  head_place TEXT CHECK (head_place IS NULL OR head_place IN ('database','bucket')),
  head_kind TEXT CHECK (head_kind IS NULL OR head_kind IN ('text','picture','video','sound','pdf','archive','other')),
  head_media_type TEXT,
  head_facts TEXT CHECK (head_facts IS NULL OR json_valid(head_facts)),
  head_preview TEXT CHECK (head_preview IS NULL OR head_preview IN ('waiting','ready','failed','none')),
  -- The size a claimed write of a big file sends.
  write_size INTEGER CHECK (write_size IS NULL OR write_size >= 0),
  -- The version whose fetch failed for good, and why.
  fetch_failed TEXT CHECK (fetch_failed IS NULL OR fetch_failed IN ('bad_bytes','gone')),
  fetch_failed_version INTEGER CHECK (fetch_failed_version IS NULL OR fetch_failed_version > 0)
    CHECK ((fetch_failed_version IS NULL) = (fetch_failed IS NULL)),
  CHECK (personal = (path_key LIKE 'personal/%')),
  CHECK (disk = 'present' OR disk_sha256 IS NULL),
  CHECK (disk = 'gone' OR disk_sha256 IS NOT NULL
         OR held IN ('too_large','over_top','ask_to_send')),
  CHECK ((sync = 'held_back') = (held IS NOT NULL)),
  CHECK ((sync IN ('refused','conflict')) = (answer IS NOT NULL)),
  CHECK (base_version > 0 OR base_deleted = 0),
  CHECK ((base_version = 0 OR base_deleted = 1) = (base_sha256 IS NULL)),
  -- Up to date: gone with its base a delete, a file the team has that never was here, or a big
  -- file not in the folder (its base is the team's newest); or on disk exactly as its base.
  CHECK (sync <> 'synced' OR (disk = 'gone' AND (base_deleted = 1 OR base_version = 0
           OR coalesce(presence IN ('not_here','coming'), 0)))
         OR (disk = 'present' AND disk_sha256 = base_sha256)),
  CHECK ((head_version = 0 OR head_deleted = 1) = (head_sha256 IS NULL)),
  CHECK (head_version > 0 OR head_deleted = 0),
  CHECK ((write_id IS NULL) = (write_base IS NULL)),
  CHECK ((write_id IS NULL) = (write_executable IS NULL)),
  CHECK (write_id IS NOT NULL OR write_sha256 IS NULL),
  CHECK (write_id IS NOT NULL OR write_size IS NULL),
  CHECK (sync <> 'conflict' OR write_id IS NOT NULL),
  -- Only a file whose newest version is in the bucket has a presence, and one that is not in
  -- the folder is not on disk.
  CHECK (presence IS NULL OR head_place = 'bucket'),
  CHECK (presence IS NULL OR presence NOT IN ('not_here','coming') OR disk = 'gone')
) STRICT;
CREATE UNIQUE INDEX project_files_path ON project_files (project_id, path_key)
  WHERE disk = 'present' AND (held IS NULL OR held <> 'bad_name');
CREATE INDEX project_files_sync ON project_files (project_id, sync);
CREATE UNIQUE INDEX project_files_write ON project_files (write_id) WHERE write_id IS NOT NULL;
CREATE INDEX project_files_plan_item ON project_files (project_id, plan_item)
  WHERE plan_item IS NOT NULL;
CREATE TABLE removed_projects (id TEXT PRIMARY KEY NOT NULL);
CREATE TABLE "sessions" (
  id TEXT PRIMARY KEY,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  attended INTEGER NOT NULL DEFAULT 1 CHECK (attended IN (0, 1)),
  agent TEXT NOT NULL CHECK (agent IN ('claude-code','antigravity','cursor','codex','opencode')),
  external_id TEXT NOT NULL,
  machine_id TEXT NOT NULL,
  generation INTEGER NOT NULL DEFAULT 1 CHECK (generation >= 1),
  state TEXT NOT NULL DEFAULT 'working' CHECK (state IN ('working','idle','paused','ended','taken_over','revoked')),
  pause_reason TEXT CHECK (pause_reason IS NULL OR pause_reason IN ('rate_limit','billing','error','person')),
  started_at INTEGER NOT NULL,
  last_event_at INTEGER NOT NULL,
  -- The machine's number of the last event applied: a late event never undoes a newer one.
  last_event_seq INTEGER NOT NULL,
  -- last_event_at plus the lease that applied then; "fresh" is `fresh_until > now`, on read.
  fresh_until INTEGER NOT NULL,
  ended_at INTEGER,
  -- The conversation this one belongs to, when the tool says.
  parent_external_id TEXT,
  -- The first prompt's title: the title of work without a ticket.
  title TEXT,
  -- A warning that waits for an event whose answer the tool shows.
  pending_warning TEXT,
  -- The tool's own transcript file, from the start hook, for checkpoints.
  transcript_path TEXT,
  files_line_at INTEGER, files_line_item TEXT, save_nudge_at INTEGER, limit_resets_at INTEGER,
  CHECK ((state = 'paused') = (pause_reason IS NOT NULL)),
  CHECK ((state IN ('ended','taken_over','revoked')) = (ended_at IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX sessions_one_open ON sessions (repository_id, agent, machine_id, external_id)
  WHERE state IN ('working','idle','paused');
CREATE UNIQUE INDEX sessions_generation
  ON sessions (repository_id, agent, machine_id, external_id, generation);
CREATE TABLE setup_changes (
  id TEXT PRIMARY KEY,
  tool TEXT NOT NULL CHECK (tool IN ('claude-code','antigravity','cursor','codex','opencode')),
  file TEXT NOT NULL CHECK (length(file) > 0),
  sha_before TEXT CHECK (sha_before IS NULL OR length(sha_before) = 64),
  -- The exact texts inserted, and the members created as paths of keys: JSON lists.
  pieces TEXT NOT NULL CHECK (json_valid(pieces) AND json_type(pieces) = 'array'),
  created TEXT NOT NULL CHECK (json_valid(created) AND json_type(created) = 'array'),
  created_file INTEGER NOT NULL CHECK (created_file IN (0, 1)),
  backup TEXT,
  state TEXT NOT NULL CHECK (state IN ('planned','applied','undone','dropped')),
  changed_ms INTEGER NOT NULL,
  CHECK (created_file = (sha_before IS NULL)),
  CHECK (created_file = 0 OR backup IS NULL),
  CHECK (backup IS NULL OR state IN ('applied','undone'))
) STRICT;
CREATE UNIQUE INDEX setup_one_live ON setup_changes (tool, file) WHERE state IN ('planned','applied');
CREATE TABLE launches (
  id TEXT PRIMARY KEY,
  takeover_id TEXT NOT NULL REFERENCES takeovers ON DELETE CASCADE,
  agent TEXT NOT NULL CHECK (agent IN ('claude-code','antigravity','cursor','codex','opencode')),
  folder TEXT NOT NULL,
  fenced INTEGER NOT NULL CHECK (fenced IN (0,1)),
  state TEXT NOT NULL CHECK (state IN ('preparing','running','ended')),
  session_id TEXT REFERENCES sessions,
  socket TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  first_tool_at INTEGER,
  ended_at INTEGER,
  CHECK ((state = 'ended') = (ended_at IS NOT NULL)),
  CHECK (first_tool_at IS NULL OR session_id IS NOT NULL)
) STRICT;
CREATE UNIQUE INDEX launches_one_active ON launches(takeover_id) WHERE state != 'ended';
CREATE TABLE fence_probes (
  agent TEXT PRIMARY KEY CHECK (agent IN ('claude-code','antigravity','cursor','codex','opencode')),
  tool_version TEXT NOT NULL,
  os TEXT NOT NULL,
  result TEXT NOT NULL CHECK (result IN ('fenced','refused')),
  refusal TEXT CHECK (refusal IS NULL OR refusal IN ('no_sandbox_tool','windows','probe_failed','tool_missing','probe_required')),
  checked_at INTEGER NOT NULL,
  CHECK ((result = 'refused') = (refusal IS NOT NULL))
) STRICT;
CREATE TABLE tool_heartbeats (
  agent TEXT PRIMARY KEY CHECK (agent IN ('claude-code','antigravity','cursor','codex','opencode')),
  last_event_at INTEGER NOT NULL
) STRICT;
CREATE TABLE message_deliveries (
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  message_id TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('waiting','giving','given','reported')),
  -- The message as the team server listed it (`api::views::MessageView`), until it is given.
  view TEXT,
  -- While a hook prints it: until when no other hook takes it.
  giving_until INTEGER,
  -- When the message was sent, by the server's clock: the oldest is given first.
  sent_at INTEGER NOT NULL,
  given_at INTEGER,
  PRIMARY KEY (session_id, message_id),
  CHECK ((view IS NOT NULL) = (state IN ('waiting', 'giving'))),
  CHECK ((giving_until IS NOT NULL) = (state = 'giving')),
  CHECK ((given_at IS NOT NULL) = (state IN ('given', 'reported')))
) STRICT;
CREATE INDEX message_deliveries_open ON message_deliveries (session_id)
  WHERE state <> 'reported';
