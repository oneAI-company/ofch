export interface BootstrapPayload {
  health: {
    ok: boolean;
    today_spend_usd: number;
    cost_caps_enabled?: boolean;
    daily_cost_cap_usd: number;
  };
  settings: DeskSettings;
  models: ModelSpec[];
  projects: Project[];
  threads: Thread[];
  active_thread: Thread | null;
}

export interface ModelSpec {
  id: string;
  label: string;
  provider: "vertex" | "anthropic" | "openai" | "gemini_api" | "bedrock";
  input_per_1m: number;
  cached_per_1m: number;
  output_per_1m: number;
}

export type SavingsBaseline = "both" | "claude_code" | "antigravity";

export type ThemeMode = "light" | "dark";
export type AppearanceMode = "system" | "light" | "dark";
export type UiFontId = string;
export type MonoFontId = string;
export type UiDensity = "compact" | "default" | "comfortable";
export type ChatWidth = "comfortable" | "wide" | "full";
export type SendShortcut = "enter" | "mod_enter";
export type TerminalPosition = "bottom" | "right";
export type DiffLayout = "unified" | "split";
export type DiffColorScheme = "standard" | "colorblind";

export interface SyntaxTokenStyle {
  color?: string;
  italic?: boolean;
  bold?: boolean;
}

export type ThemeSyntaxMap = Record<string, SyntaxTokenStyle>;

export interface SidebarRowLayout {
  top: string[];
  middle: string[];
  bottom: string[];
  hidden: string[];
  keep?: string[];
}

export interface KeybindingRule {
  key: string;
  command: string;
  when?: string;
  disabled?: boolean;
}

export interface OpenVsxExtension {
  id: string;
  namespace: string;
  name: string;
  display_name: string;
  description: string;
  version: string;
  downloads: number;
  rating?: number | null;
  icon_url?: string | null;
}

export interface ProjectScript {
  id: string;
  name: string;
  command: string;
  icon: "play" | "test" | "lint" | "build" | "configure" | "clean";
  run_on_worktree_create: boolean;
  run_on_settle: boolean;
  async: boolean;
  preview_url?: string | null;
}

export interface ProjectConfig {
  default_workspace_mode?: "local" | "worktree" | null;
  default_model?: string | null;
  default_effort?: string | null;
  readonly_folders: string[];
  scripts: ProjectScript[];
  sha256: string;
  file_path: string;
}

export interface ProjectConfigResponse {
  exists: boolean;
  approved: boolean;
  config: ProjectConfig | null;
  error?: string;
}

export interface ThemeTokens {
  bg_page: string;
  bg_paper: string;
  bg_white: string;
  ink_primary: string;
  ink_secondary: string;
  ink_muted: string;
  border_primary: string;
  accent_pine: string;
  accent_error: string;
}

export interface CustomTheme {
  id: string;
  name: string;
  mode: ThemeMode;
  description?: string;
  builtin?: boolean;
  signature?: boolean;
  source_file?: string;
  collection?: string;
  css?: string;
  syntax?: ThemeSyntaxMap;
  background_image?: string;
  tokens: ThemeTokens;
}

export interface DeskSettings {
  vertex_project: string;
  vertex_location: string;
  vertex_account: string;
  anthropic_api_key: string;
  anthropic_api_key_set?: boolean;
  openai_api_key: string;
  openai_api_key_set?: boolean;
  gemini_api_key: string;
  gemini_api_key_set?: boolean;
  bedrock_api_key?: string;
  bedrock_api_key_set?: boolean;
  bedrock_region?: string;
  default_model: string;
  default_effort: string;
  cost_caps_enabled?: boolean;
  default_max_cost_usd: number;
  daily_cost_cap_usd: number;
  show_reasoning: boolean;
  show_tool_turns?: boolean;
  show_full_brand_name?: boolean;
  trust_mode?: boolean;
  show_cost_savings?: boolean;
  savings_baseline?: SavingsBaseline;
  theme: string;
  appearance_mode?: AppearanceMode;
  theme_light?: string;
  theme_dark?: string;
  custom_themes?: CustomTheme[];
  themes_dir?: string;
  font_sans?: UiFontId;
  font_mono?: MonoFontId;
  font_composer?: string;
  font_size_ui?: number;
  font_size_code?: number;
  font_size_composer?: number;
  ui_density?: UiDensity;
  chat_width?: ChatWidth;
  send_shortcut?: SendShortcut;
  sidebar_row_layout?: SidebarRowLayout;
  sidebar_width?: number;
  inspector_width?: number;
  terminal_height?: number;
  terminal_position?: TerminalPosition;
  diff_layout?: DiffLayout;
  diff_color_scheme?: DiffColorScheme;
  diff_ignore_whitespace?: boolean;
  diff_default_expanded?: boolean;
  auto_open_inspector?: boolean;
  telemetry: boolean;
  cloud_url?: string;
  cloud_token_set?: boolean;
  cloud_signed_in?: boolean;
  cloud_user_email?: string;
  cloud_user_name?: string;
  cloud_user_role?: string;
  cloud_org_id?: string;
  cloud_org_name?: string;
  cloud_use_managed_llm?: boolean;
  remote_enabled?: boolean;
  remote_relay_url?: string;
  remote_host_id?: string;
}

export interface RemoteStatus {
  enabled: boolean;
  signed_in: boolean;
  connected: boolean;
  connected_clients: number;
  host_id: string;
  host_name: string;
  relay_url: string;
  last_error: string;
}

export interface RemotePairCode {
  ok: boolean;
  code: string;
  host_id: string;
  host_name: string;
  expires_in: number;
  expires_at: string;
  relay_url: string;
  qr_uri: string;
}

export interface RemoteDevice {
  jti: string;
  device_name: string;
  created_at: string;
  status: string;
  online: boolean;
}

export interface SiblingSuggestion {
  name: string;
  path: string;
  is_git: boolean;
}

export interface ThreadExtraFolder {
  path: string;
  workspace_path: string;
  name: string;
  access: "ro" | "rw";
  workspace_mode?: "local" | "worktree";
  branch?: string;
  is_git?: boolean;
}

export interface ThreadFolderSuggestions {
  projects: SiblingSuggestion[];
  siblings: SiblingSuggestion[];
}

export interface Project {
  id: string;
  name: string;
  path: string;
  is_git?: boolean;
  branch?: string;
  head_sha?: string;
  head_date?: string;
  remote_url?: string;
  remote_repo?: string;
  remote_ref?: string;
  remote_date?: string;
  ahead?: number;
  behind?: number;
  readonly_folders?: string[];
  last_model?: string;
  last_effort?: string;
  last_workspace_mode?: "local" | "worktree";
}

export interface OrgProviderSummary {
  ids: string[];
  labels: string[];
  has_keyless: boolean;
  vertex_wif_project?: string | null;
  bedrock_oidc_region?: string | null;
}

export interface CloudStatus {
  signed_in: boolean;
  /** Signed in before, but the session has ended */
  session_expired?: boolean;
  /** The cloud did not answer, so `org` lacks the providers */
  org_lookup_failed?: boolean;
  cloud_url: string;
  admin_url: string;
  use_managed_llm: boolean;
  org_providers?: OrgProviderSummary | null;
  org_error?: string | null;
  user: { email: string; name: string; role: string } | null;
  org: {
    id: string;
    name: string;
    plan?: string;
    my_role?: string;
    budget?: {
      max_run_usd?: number;
      max_daily_usd?: number;
      max_monthly_usd?: number;
      member_daily_usd?: number;
      member_monthly_usd?: number;
    };
    spend?: {
      org_daily_usd?: number;
      org_monthly_usd?: number;
      member_daily_usd?: number;
      member_monthly_usd?: number;
    };
    policies?: {
      show_cost_savings?: boolean;
      savings_baseline?: SavingsBaseline;
      claude_code_multiplier?: number;
      antigravity_multiplier?: number;
    };
    savings?: {
      enabled?: boolean;
      baseline?: SavingsBaseline;
      claude_code_multiplier?: number;
      antigravity_multiplier?: number;
      methodology?: string;
      benchmark_url?: string;
    };
    providers?: {
      gemini?: { enabled?: boolean; key_configured?: boolean };
      vertex?: {
        enabled?: boolean;
        auth_mode?: "wif" | "sa_json" | string;
        sa_configured?: boolean;
        wif_configured?: boolean;
        wif_provider?: string;
        impersonate_sa?: string;
        project?: string;
        location?: string;
      };
      anthropic?: { enabled?: boolean; key_configured?: boolean };
      openai?: { enabled?: boolean; key_configured?: boolean };
      bedrock?: {
        enabled?: boolean;
        auth_mode?: "oidc" | "api_key" | string;
        key_configured?: boolean;
        oidc_configured?: boolean;
        role_arn?: string;
        audience?: string;
        region?: string;
      };
      allowed_models?: string[];
      voice_addon_enabled?: boolean;
    };
    billing?: {
      tier?: string;
      subscription_status?: string;
      comped?: boolean;
      seat_limit?: number;
      current_period_end?: string;
    };
  } | null;
}

export interface AutopilotRun {
  id: string;
  business: string;
  mode?: string;
  status: string;
  title?: string;
  model?: string;
  cost_usd?: number;
  turns?: number;
  pr_urls?: string[];
  started_at?: string;
  triggered_by?: string;
}

export interface AutopilotAgent {
  slug: string;
  org_id: string;
  name: string;
  repo: string;
  default_branch?: string;
  mission?: string;
  model?: string;
  status: "active" | "paused" | string;
  budget?: { max_run_usd?: number; max_daily_usd?: number; max_monthly_usd?: number };
  sensors?: { pr_feedback?: boolean; daily_cycle?: boolean; schedule_utc?: string };
  guardrails?: { require_draft_pr?: boolean; pre_pr_gate?: boolean };
  github_connected?: boolean;
  recent_runs?: AutopilotRun[];
  runs?: AutopilotRun[];
  last_run?: AutopilotRun | null;
}

export interface AutopilotPr {
  number: number;
  title: string;
  draft: boolean;
  state: string;
  html_url: string;
  head_ref: string;
  base_ref: string;
  user: string;
  updated_at: string;
}

export interface ToolRecord {
  kind: "bash" | "view_image";
  cmd: string;
  summary?: string;
  exit: number;
  duration: string;
  output: string;
  truncated?: boolean;
  image_data_url?: string;
}

export interface ArtifactChangeRef {
  name: string;
  kind: string;
  version: number;
  size: number;
  updated_at: string;
}

export interface McpAppEntrypoint {
  type: "aux_pane" | "global" | string;
  title?: string;
  hideFloatingComposer?: boolean;
}

export interface McpAppChangeRef {
  id: string;
  server: string;
  tool_name: string;
  tool_title: string;
  resource_uri: string;
  prefers_pane: boolean;
  status: string;
  revision: number;
  updated_at: string;
}

export interface McpAppView {
  id: string;
  thread_id: string;
  server: string;
  tool_name: string;
  tool_title: string;
  tool?: Record<string, unknown>;
  resource_uri: string;
  prefers_pane: boolean;
  entrypoints?: McpAppEntrypoint[];
  args?: Record<string, unknown>;
  result?: Record<string, unknown> | null;
  status: "loading" | "ready" | "error" | "cancelled";
  cancel_reason?: string | null;
  revision: number;
  created_at: string;
  updated_at: string;
}

export interface McpAppCatalogItem {
  server: string;
  tool: string;
  title: string;
  description: string;
  resource_uri: string;
  prefers_pane: boolean;
  entrypoints?: McpAppEntrypoint[];
  can_launch_empty: boolean;
}

export interface McpAppPrepared {
  render_url: string;
  mime_type: string;
  csp: {
    connectDomains?: string[];
    resourceDomains?: string[];
    frameDomains?: string[];
    baseUriDomains?: string[];
  };
  permissions: {
    camera?: Record<string, never>;
    microphone?: Record<string, never>;
    geolocation?: Record<string, never>;
    clipboardWrite?: Record<string, never>;
  };
  prefers_border?: boolean | null;
  scrollable: boolean;
  view: McpAppView;
}

export interface McpAppContextAttachment {
  viewId: string;
  appTitle: string;
  label: string;
  description?: string;
  text: string;
}

export interface ArtifactVersion {
  v: number;
  ts: string;
  size: number;
  sha256: string;
}

export interface ArtifactMeta {
  name: string;
  kind: "html" | "markdown" | "svg" | "mermaid" | "csv" | "json" | "image" | "code";
  current_version: number;
  size: number;
  versions: ArtifactVersion[];
  created_at: string;
  updated_at: string;
}

export interface ArtifactDetail {
  meta: ArtifactMeta;
  version: number;
  kind: ArtifactMeta["kind"];
  content: string;
  data_url: string;
}

export interface BrowserConsoleEntry {
  level: string;
  text: string;
  ts: string;
}

export interface BrowserNetworkError {
  kind: string;
  status?: number;
  url?: string;
  error?: string;
  type?: string;
  ts: string;
}

export interface BrowserStatusPayload {
  type?: string;
  running: boolean;
  headed: boolean;
  manual_auth?: boolean;
  pre_auth_url?: string;
  url: string;
  title: string;
  viewport: { width: number; height: number };
  frame: string;
  console: BrowserConsoleEntry[];
  network_errors: BrowserNetworkError[];
  error_count: number;
}

export interface HistoryImage {
  name: string;
  display_name?: string;
  mime_type: string;
  size_bytes?: number;
  data_url: string;
}

export interface HistoryFile {
  name: string;
  display_name?: string;
  kind?: "file";
  mime_type: string;
  size_bytes?: number;
}

export interface UploadedAttachment {
  id: string;
  kind: "image" | "file";
  name: string;
  display_name: string;
  path: string;
  mime_type: string;
  size_bytes: number;
  data_url: string;
}

export interface HistoryItem {
  kind: "user" | "turn";
  text?: string;
  steered?: boolean;
  invoked_skills?: string[];
  images?: HistoryImage[];
  files?: HistoryFile[];
  turn?: number;
  model?: string;
  resolved_model?: string;
  thinking_level?: string;
  thoughts?: string;
  tools?: ToolRecord[];
  artifacts?: ArtifactChangeRef[];
  mcp_apps?: McpAppChangeRef[];
  input_tokens?: number;
  cached_tokens?: number;
  cache_pct?: number;
  cost_usd?: number;
  meter?: string;
  ts?: string;
}

export interface ThreadTimer {
  id: string;
  thread_id: string;
  kind: "once" | "watch" | "every" | string;
  prompt: string;
  label: string;
  duration_secs: number;
  interval_secs: number;
  max_runs: number;
  runs: number;
  gate_cmd: string;
  status: string;
  created_at_ms: number;
  wake_at_ms: number;
  next_check_at_ms: number;
  last_check_at_ms: number;
  last_check_exit: number | null;
  last_check_output: string;
  last_dispatched_at_ms: number;
}

export interface PlanStep {
  title: string;
  status: "pending" | "in_progress" | "done" | "skipped" | "failed" | string;
}

export interface McpServer {
  name: string;
  /** Reached over the web. Others run on this Mac. */
  remote: boolean;
  target: string;
  logged_in: boolean;
}

export interface PendingHostApproval {
  id: string;
  /** "mcp" for an MCP tool that changes something, otherwise a shell command */
  kind?: "mcp";
  server?: string;
  tool?: string;
  args?: unknown;
  thread_id: string;
  command: string;
  blocked_path: string;
  reason: string;
  created_at: string;
}

export interface PendingShellEvent {
  command: string;
  exit_code: number;
  duration_secs: number;
  output: string;
  ts: string;
}

export interface Thread {
  id: string;
  project_id: string;
  project_name: string;
  title: string;
  workspace_path: string;
  repo_path: string;
  workspace_mode: "local" | "worktree";
  branch: string;
  base_sha: string;
  model: string;
  effort: string;
  max_cost_usd: number;
  status: string;
  turns: number;
  turn1_tokens: number;
  ctx_tokens: number;
  cache_pct: number;
  cost_usd: number;
  skills_loaded: string[];
  extra_folders?: ThreadExtraFolder[];
  project_readonly_folders?: string[];
  pinned?: boolean;
  archived?: boolean;
  created_at?: string;
  updated_at?: string;
  pr_url: string;
  queued_prompts?: string[];
  timers?: ThreadTimer[];
  steps?: PlanStep[];
  pending_approval?: PendingHostApproval | null;
  pending_shell_events?: PendingShellEvent[];
  running_client?: string;
  history?: HistoryItem[];
  history_compact?: boolean;
  artifacts?: ArtifactMeta[];
}

export interface DiffLine {
  t: "hunk" | "add" | "del" | "ctx";
  n: number | "";
  s: string;
  text: string;
}

export interface DiffFile {
  path: string;
  status: string;
  add: number;
  del: number;
  lines: DiffLine[];
}

export interface DiffPayload {
  is_git: boolean;
  branch: string;
  files: DiffFile[];
  total_add: number;
  total_del: number;
}

export interface TranscriptEntry {
  index: number;
  role: string;
  title: string;
  bytes: number;
  approx_tokens: number;
  prunable: boolean;
  pruned: boolean;
}

export type SkillScope = "project" | "personal" | "company" | "builtin" | string;

export interface SkillItem {
  name: string;
  description: string;
  path: string;
  source: string;
  scope?: SkillScope;
  user_invocable?: boolean;
  user_invocation_only?: boolean;
  loaded: boolean;
}

export interface SessionSearchMatch {
  thread_id: string;
  thread_title: string;
  project_name: string;
  archived: boolean;
  history_index: number;
  turn: number | null;
  role: "user" | "assistant" | "tool";
  match_field: "message" | "reply" | "command" | "output" | "attachment";
  tool_cmd: string;
  snippet: string;
  score: number;
}
