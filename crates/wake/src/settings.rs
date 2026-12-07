use crate::i18n::t;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
#[cfg(unix)]
use gpui_component::input::{Input, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
    StyledExt as _, TitleBar, WindowExt as _,
};

use wake_core::models::AgentId;

use crate::format::tilde_path;
use crate::ui::{
    action_button, axis_inset, lead_slot, overlay_layers, rails_factor, show_in_fm, sidebar_title,
    zpx, Zpx, BUTTON_SM_H, FONT_BODY, FONT_CAPTION, FONT_DISPLAY, FONT_LABEL, FONT_TITLE,
    ICON_TEXT_GAP, LEAD_BOX, NAV_ICON, RADIUS_BUTTON, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL,
    SPACE_XS, SPACE_XXL,
};
use crate::update::{self, UpdateStatus};
use crate::workbench::{
    DataSourceRow, LocationSettingsSnapshot, MemoryLocationRow, MemoryLocationSettingsSnapshot,
    OpenAbout, OpenSettings, OpenUpdates, Workbench,
};
use crate::{theme, theme::AppearancePreference};
#[cfg(unix)]
use agent_cospace_daemon::ipc::{Request as ArchiveRequest, Response as ArchiveResponse};
use std::rc::Rc;

const SETTINGS_SIDEBAR_W: Zpx = Zpx(180.);
/// 侧栏顶上的标题栏条(gpui-component TitleBar 默认的 34px)。显式给成随缩放的同值:
/// traffic light 随缩放挪位,这条不跟着变高的话灯就落到它的下沿上
const SETTINGS_TITLEBAR_H: Zpx = Zpx(34.);
/// 导航列的容器内边距(上下两组共用)
const NAV_EDGE: Zpx = SPACE_SM;
/// 导航项左内边距:行首槽位(与主窗侧栏同一个 LEAD_BOX,图标在里面居中)的中心压在侧栏中轴
/// (红灯中心线)上,26.75 − 9(槽位半宽) − 8(NAV_EDGE)。槽位加 ICON_TEXT_GAP 让文字起点与
/// 主窗导航行一致——原先图标不进槽位、间距补成 8 凑近;只把间距改成 6 的话文字反而左移 1.5
const NAV_ITEM_INSET: Zpx = axis_inset(LEAD_BOX, NAV_EDGE);
const SETTINGS_PAGE_TOP: Zpx = Zpx(38.);
/// Connect 页两条 Setup guide 的去处:MCP 面与命令行面各自的完整文档
const CONNECT_GUIDE_URL: &str = "https://github.com/iAmCorey/Wake/blob/main/docs/mcp.md";
const CONNECT_CLI_GUIDE_URL: &str = "https://github.com/iAmCorey/Wake/blob/main/docs/cli.md";
const CONNECT_CLAUDE_PLUGIN_GUIDE_URL: &str =
    "https://github.com/iAmCorey/Wake/blob/main/docs/cli.md#claude-code-plugin";
const CONNECT_CODEX_PLUGIN_GUIDE_URL: &str =
    "https://github.com/iAmCorey/Wake/blob/main/docs/cli.md#codex-plugin";

fn icon(path: &'static str) -> Icon {
    Icon::empty().path(path)
}

fn format_storage_size(bytes: u64) -> String {
    const KIB: f64 = 1024.;
    const MIB: f64 = KIB * 1024.;
    const GIB: f64 = MIB * 1024.;
    let bytes = bytes as f64;
    if bytes >= GIB {
        format!("{:.1} GB", bytes / GIB)
    } else if bytes >= MIB {
        format!("{:.1} MB", bytes / MIB)
    } else if bytes >= KIB {
        format!("{:.1} KB", bytes / KIB)
    } else {
        format!("{} bytes", bytes as u64)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsPage {
    General,
    Appearance,
    Locations,
    MemoryLocations,
    Remotes,
    Connect,
    #[cfg(unix)]
    Company,
    Data,
    Updates,
    About,
}

/// Settings 内常规文字按钮共用一套尺寸和材质；避免页面各自混用
/// outline / primary / 默认 ButtonGroup 后形成多套视觉语言。
/// pub(crate):详情页的单段 Open In 按钮(workbench)用同一配方。
pub(crate) fn settings_button(button: Button, cx: &App) -> Button {
    let theme = cx.theme();
    button
        .custom(
            ButtonCustomVariant::new(cx)
                .color(theme.secondary)
                .foreground(theme.secondary_foreground)
                .hover(theme.secondary_hover)
                .active(theme.secondary_active),
        )
        .border_1()
        .border_color(theme.border)
        .small()
        .rounded(RADIUS_BUTTON)
}

/// 设置页里真正需要用户继续完成的主操作。保持 6px 圆角，但使用中号高度、
/// primary 填充和轻阴影，让它与普通的重试 / 再检查动作拉开层级。
pub(crate) fn settings_primary_button(button: Button, cx: &App) -> Button {
    let theme = cx.theme();
    button
        .custom(
            ButtonCustomVariant::new(cx)
                .color(theme.primary)
                .foreground(theme.primary_foreground)
                .hover(theme.primary_hover)
                .active(theme.primary_active)
                .shadow(true),
        )
        .border_1()
        .border_color(theme.primary)
        .rounded(RADIUS_BUTTON)
        .map(action_button)
}

/// Settings 各页顶部的标题 + 一句说明(版式只写一次:SPACE_XXL 边距、
/// SETTINGS_PAGE_TOP 顶距、FONT_TITLE semibold + FONT_CAPTION muted)
fn settings_page_header(title: &'static str, subtitle: &'static str, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .flex_shrink_0()
        .px(SPACE_XXL)
        .pt(SETTINGS_PAGE_TOP)
        .pb(SPACE_XL)
        .gap(zpx(5.))
        .child(
            div()
                .text_size(FONT_TITLE)
                .font_semibold()
                .text_color(theme.foreground)
                .child(title),
        )
        .child(
            div()
                .text_size(FONT_CAPTION)
                .text_color(theme.muted_foreground)
                .child(subtitle),
        )
}

/// 设置行右侧的下拉(语言、缩放):描边小按钮 + 当前值 + chevron,菜单项由调用方填
fn select_control(
    id: &'static str,
    label: impl Into<SharedString>,
    menu_min_w: Zpx,
    items: impl Fn(PopupMenu) -> PopupMenu + 'static,
) -> AnyElement {
    Button::new(id)
        .outline()
        .small()
        .rounded(RADIUS_BUTTON)
        .label(label)
        .icon(icon("icons/chevron-down.svg").with_size(zpx(14.)))
        .dropdown_menu(move |menu, _, _| items(menu.min_w(menu_min_w)))
        .into_any_element()
}

/// 页内区块标题(Data 页的 Storage / Hidden sessions、Connect 页的各块)
fn section_title(label: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_shrink_0()
        .text_size(FONT_CAPTION)
        .font_semibold()
        .text_color(cx.theme().foreground)
        .child(label.into())
}

/// 圆角卡,行与行之间一条 hairline(Session / Memory locations 的每一家、Data 页已隐藏的会话)
fn hairline_card(rows: impl IntoIterator<Item = AnyElement>, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .children(rows.into_iter().enumerate().map(|(ix, row)| {
            div()
                .w_full()
                .when(ix > 0, |this| this.border_t_1().border_color(theme.border))
                .child(row)
        }))
}

/// "一张卡一行"的信息卡(Data、Connect、Updates 的卡与 General / Appearance 的设置行
/// 共用):popover 底圆角卡,行高由调用方给(设置行 72、其余 84),主信息 FONT_BODY,
/// 副行由调用方给(caption 级),右侧一个操作
fn settings_info_card(
    primary: impl Into<SharedString>,
    details: Vec<AnyElement>,
    trailing: AnyElement,
    min_h: Pixels,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    // overflow_hidden 让 taffy 把这张卡的 min-height 当 0,放进滚动列里会被
    // 压扁到只剩一行;固定内容的卡必须 flex_shrink_0(CLAUDE.md 的 flex 陷阱)
    v_flex()
        .w_full()
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .child(
            h_flex()
                .min_h(min_h)
                .px(SPACE_LG)
                .py(SPACE_MD)
                .gap(SPACE_LG)
                .items_center()
                // 放不下时右侧控件换到下一行,而不是把标题挤成一字一行(界面放大后
                // 设置窗常常比内容窄:窗口大小不随档位变)。100% 档宽度够,不换行,
                // py 也小于 min_h 留的余量,版式不变
                .flex_wrap()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(zpx(180.))
                        .gap(zpx(3.))
                        .child(
                            div()
                                .text_size(FONT_BODY)
                                .text_color(theme.foreground)
                                .child(primary.into()),
                        )
                        .children(details),
                )
                .child(trailing),
        )
}

/// 一个并排辅助二进制的三件事。两张卡同构,所以探测也只写一遍
struct BinaryFacts {
    path: String,
    display: SharedString,
    exists: bool,
}

impl BinaryFacts {
    fn probe(stem: &str) -> Self {
        let found = wake_core::mcp::sibling_named(stem);
        let exists = found.as_ref().is_some_and(|p| p.is_file());
        // 找不到就退回裸名,展示时至少还是个可辨认的东西
        let path = found
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| stem.to_string());
        Self {
            display: tilde_path(&path).into(),
            exists,
            path,
        }
    }
}

/// Connect 页展示的事实,开窗时算一次:current_exe/stat/片段拼装都不该跑在
/// 每帧的 render 里(CLAUDE.md:render 里的路径探测必须缓存)
struct ConnectInfo {
    mcp: BinaryFacts,
    cli: BinaryFacts,
    /// 把 wake-cli 放进 PATH 的那条命令;deb/tar 已在 `…/bin` 里、或 Windows
    /// 上没有一行命令能说清时为 None,那时就不给这个按钮
    cli_path_command: Option<String>,
    /// MCP clients 卡的三行:文案与片段来自 wake-core,与 `wake-mcp setup`
    /// 同源;GUI 只展示与复制,不代写别家配置
    snippets: Vec<wake_core::mcp::SetupSnippet>,
    /// Claude Code plugin 与 Codex plugin 两块各一行,与 `wake-cli setup` 同源;这个平台不给
    /// (`cli::AGENT_PLUGINS` 为假,即 Windows)时是 None,两块都不画
    claude_plugin: Option<wake_core::mcp::SetupSnippet>,
    codex_plugin: Option<wake_core::mcp::SetupSnippet>,
}

impl ConnectInfo {
    fn probe() -> Self {
        let mcp = BinaryFacts::probe("wake-mcp");
        let cli = BinaryFacts::probe("wake-cli");
        Self {
            snippets: wake_core::mcp::setup_snippets(std::path::Path::new(&mcp.path)),
            claude_plugin: wake_core::cli::AGENT_PLUGINS
                .then(wake_core::cli::claude_plugin_snippet),
            codex_plugin: wake_core::cli::AGENT_PLUGINS.then(wake_core::cli::codex_plugin_snippet),
            cli_path_command: wake_core::cli::path_command(std::path::Path::new(&cli.path)),
            mcp,
            cli,
        }
    }
}

pub(crate) struct SettingsView {
    focus_handle: FocusHandle,
    workbench: Entity<Workbench>,
    appearance: AppearancePreference,
    show_unavailable: bool,
    connect: ConnectInfo,
    /// Connect 页里展开了代码片段的行(按 snippets 下标);Settings 重开即复位
    connect_shown: std::collections::HashSet<usize>,
    /// 刚复制过的按钮 id:图标原地变对勾(tooltip 说 Copied)1.6s。不用 toast——gpui-component 的
    /// 通知在窗口失活或被悬停时会暂停自动关闭,Settings 这种从属窗里它常常就
    /// 挂着不走(用户 2026-09-08 反馈);主界面的 Copy Session ID / Copy code 也
    /// 从不弹通知
    copied: Option<SharedString>,
    /// 连点时只有最后一次的定时器能清掉 copied
    copied_generation: u64,
    /// Session locations / Memory locations 两页的快照:各是三条 SQL + 每路径一次 stat,
    /// 在 observe Workbench 的回调里取一次(配置变更、扫描进度、记忆同步收尾都会
    /// notify),不在 render 里每帧算——原先 hover 一下就重查一遍库(2026-09-22 /simplify)
    locations: LocationSettingsSnapshot,
    memory_locations: MemoryLocationSettingsSnapshot,
    #[cfg(unix)]
    archive: Option<ArchiveResponse>,
    #[cfg(unix)]
    archive_error: Option<String>,
    #[cfg(unix)]
    archive_busy: bool,
    #[cfg(unix)]
    local_delete_pending: Option<String>,
    #[cfg(unix)]
    archive_custom_agent: String,
    #[cfg(unix)]
    archive_custom_root_input: Entity<InputState>,
    #[cfg(unix)]
    archive_new_data_root_input: Entity<InputState>,
    #[cfg(unix)]
    archive_relocate_pending: Option<String>,
    #[cfg(unix)]
    share_preview: Option<agent_cospace_daemon::sharing::SharePreview>,
    #[cfg(unix)]
    company_status: Option<agent_cospace_daemon::connection::ConnectionStatus>,
    #[cfg(unix)]
    company_projects: Vec<agent_cospace_daemon::connection::Project>,
    #[cfg(unix)]
    company_presence: Option<serde_json::Value>,
    #[cfg(unix)]
    company_cancel_pending: Option<String>,
    #[cfg(unix)]
    company_active_project: Option<String>,
    #[cfg(unix)]
    company_publications: Vec<agent_cospace_daemon::connection::Publication>,
    #[cfg(unix)]
    company_detail: Option<serde_json::Value>,
    #[cfg(unix)]
    company_detail_id: Option<String>,
    #[cfg(unix)]
    company_search_results: Option<serde_json::Value>,
    #[cfg(unix)]
    company_search_input: Entity<InputState>,
    #[cfg(unix)]
    company_page_open: bool,
    #[cfg(unix)]
    company_view_generation: u64,
    #[cfg(unix)]
    company_bindings: Vec<agent_cospace_archive::LocalShareBinding>,
    #[cfg(unix)]
    company_uploads: Vec<agent_cospace_archive::CompanyUploadStatus>,
    #[cfg(unix)]
    company_suppressed: Vec<agent_cospace_archive::SuppressedSource>,
    #[cfg(unix)]
    company_exclusions: Vec<agent_cospace_archive::ExcludedSource>,
    #[cfg(unix)]
    withdraw_pending: Option<String>,
    #[cfg(unix)]
    share_target_project: Option<String>,
    #[cfg(unix)]
    share_history_mode: String,
    #[cfg(unix)]
    share_excluded: std::collections::HashSet<String>,
    #[cfg(unix)]
    company_url_input: Entity<InputState>,
    #[cfg(unix)]
    company_username_input: Entity<InputState>,
    #[cfg(unix)]
    company_password_input: Entity<InputState>,
    #[cfg(unix)]
    company_new_password_input: Entity<InputState>,
    /// 上次挪 traffic light 时的缩放档位(`ui_zoom::changed`)
    zoom: u16,
    _workbench_observer: Option<Subscription>,
}

/// location 行菜单里的一个动作(Edit… / Remove):Settings 只转发给 Workbench
type RowAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// 行末的 `…` 菜单(两页共用):Edit…(可编辑的行)、Show in Finder(路径存在时)、分隔线 +
/// Remove(可删的自定义行);每项都是 Option,两页按自己的规则给
fn row_menu(
    ix: usize,
    edit: Option<RowAction>,
    reveal: Option<SharedString>,
    remove: Option<RowAction>,
) -> impl IntoElement {
    Button::new(("settings-location-menu", ix))
        .ghost()
        .small()
        .rounded(RADIUS_BUTTON)
        .icon(icon("icons/more-horizontal.svg").with_size(zpx(14.)))
        .dropdown_menu(move |menu, _, _| {
            let mut menu = menu.min_w(zpx(180.));
            if let Some(edit) = edit.clone() {
                menu = menu.item(
                    PopupMenuItem::new(t("Edit…")).on_click(move |_, window, cx| edit(window, cx)),
                );
            }
            if let Some(path) = reveal.clone() {
                menu = menu.item(PopupMenuItem::new(show_in_fm()).on_click(move |_, _, _| {
                    wake_core::services::terminal::open_in_file_manager(path.as_ref())
                }));
            }
            if let Some(remove) = remove.clone() {
                menu = menu.separator().item(
                    PopupMenuItem::new(t("Remove"))
                        .on_click(move |_, window, cx| remove(window, cx)),
                );
            }
            menu
        })
}

/// 快照的行按 agent 成组(快照已按 AgentId 声明序排好,相邻同家即一组)
fn group_by_agent<R>(rows: Vec<R>, agent: impl Fn(&R) -> AgentId) -> Vec<(AgentId, Vec<R>)> {
    let mut groups: Vec<(AgentId, Vec<R>)> = Vec::new();
    for row in rows {
        match groups.last_mut() {
            Some((a, rows)) if *a == agent(&row) => rows.push(row),
            _ => groups.push((agent(&row), vec![row])),
        }
    }
    groups
}

impl SettingsView {
    pub(crate) fn new(
        workbench: Entity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        #[cfg(unix)]
        let company_url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://company.example"));
        #[cfg(unix)]
        let archive_custom_root_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("Native session source path")));
        #[cfg(unix)]
        let archive_new_data_root_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("New archive data directory")));
        #[cfg(unix)]
        let company_username_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("Company username")));
        #[cfg(unix)]
        let company_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("Password"))
                .masked(true)
        });
        #[cfg(unix)]
        let company_new_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("New password for first login, if required"))
                .masked(true)
        });
        #[cfg(unix)]
        let company_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("Search company project")));
        let observed = workbench.clone();
        // Settings 是在 Workbench::open_settings 的 update 栈内创建的；此处
        // 立即 observe 会尝试反读仍被独占借用的 Workbench，触发 double lease。
        // 下一帧注册时外层 update 已退出。
        cx.on_next_frame(window, move |this, _, cx| {
            this.refresh_snapshots(observed.read(cx));
            this._workbench_observer = Some(cx.observe(&observed, |this, workbench, cx| {
                this.refresh_snapshots(workbench.read(cx));
                #[cfg(unix)]
                {
                    let company_open = workbench.read(cx).settings_page() == SettingsPage::Company;
                    if company_open != this.company_page_open {
                        this.company_page_open = company_open;
                        this.company_view_generation = this.company_view_generation.wrapping_add(1);
                        this.company_projects.clear();
                        this.company_presence = None;
                        this.company_active_project = None;
                        this.company_publications.clear();
                        this.company_detail = None;
                        this.company_detail_id = None;
                        this.company_search_results = None;
                        if company_open && this.company_status.is_some() && !this.archive_busy {
                            this.archive_request(
                                ArchiveRequest::CompanyValidate {
                                    project_id: None,
                                    publication_id: None,
                                },
                                cx,
                            );
                        }
                    }
                }
                cx.notify()
            }));
            #[cfg(unix)]
            {
                this.company_page_open =
                    this.workbench.read(cx).settings_page() == SettingsPage::Company;
                this.archive_request(ArchiveRequest::LocalSessions, cx);
                cx.spawn(async move |this, cx| loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(5))
                        .await;
                    if this
                        .update(cx, |this, cx| {
                            if !this.archive_busy {
                                let company_open = this.workbench.read(cx).settings_page()
                                    == SettingsPage::Company
                                    && this.company_status.is_some();
                                this.archive_request(
                                    if company_open {
                                        ArchiveRequest::CompanyValidate {
                                            project_id: this.company_active_project.clone(),
                                            publication_id: this.company_detail_id.clone(),
                                        }
                                    } else if this.workbench.read(cx).settings_page()
                                        == SettingsPage::Data
                                    {
                                        ArchiveRequest::LocalSessions
                                    } else {
                                        ArchiveRequest::Sources
                                    },
                                    cx,
                                );
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                })
                .detach();
            }
            cx.notify();
        });
        Self {
            focus_handle: cx.focus_handle(),
            workbench,
            appearance: theme::appearance_preference(),
            show_unavailable: false,
            connect: ConnectInfo::probe(),
            connect_shown: Default::default(),
            copied: None,
            copied_generation: 0,
            zoom: crate::ui_zoom::percent(),
            locations: LocationSettingsSnapshot {
                rows: Vec::new(),
                diverged: false,
            },
            memory_locations: MemoryLocationSettingsSnapshot {
                rows: Vec::new(),
                diverged: false,
            },
            #[cfg(unix)]
            archive: None,
            #[cfg(unix)]
            archive_error: None,
            #[cfg(unix)]
            archive_busy: false,
            #[cfg(unix)]
            local_delete_pending: None,
            #[cfg(unix)]
            archive_custom_agent: "codex".into(),
            #[cfg(unix)]
            archive_custom_root_input,
            #[cfg(unix)]
            archive_new_data_root_input,
            #[cfg(unix)]
            archive_relocate_pending: None,
            #[cfg(unix)]
            share_preview: None,
            #[cfg(unix)]
            company_status: None,
            #[cfg(unix)]
            company_projects: Vec::new(),
            #[cfg(unix)]
            company_presence: None,
            #[cfg(unix)]
            company_cancel_pending: None,
            #[cfg(unix)]
            company_active_project: None,
            #[cfg(unix)]
            company_publications: Vec::new(),
            #[cfg(unix)]
            company_detail: None,
            #[cfg(unix)]
            company_detail_id: None,
            #[cfg(unix)]
            company_search_results: None,
            #[cfg(unix)]
            company_search_input,
            #[cfg(unix)]
            company_page_open: false,
            #[cfg(unix)]
            company_view_generation: 0,
            #[cfg(unix)]
            company_bindings: Vec::new(),
            #[cfg(unix)]
            company_uploads: Vec::new(),
            #[cfg(unix)]
            company_suppressed: Vec::new(),
            #[cfg(unix)]
            company_exclusions: Vec::new(),
            #[cfg(unix)]
            withdraw_pending: None,
            #[cfg(unix)]
            share_target_project: None,
            #[cfg(unix)]
            share_history_mode: "new".into(),
            #[cfg(unix)]
            share_excluded: Default::default(),
            #[cfg(unix)]
            company_url_input,
            #[cfg(unix)]
            company_username_input,
            #[cfg(unix)]
            company_password_input,
            #[cfg(unix)]
            company_new_password_input,
            _workbench_observer: None,
        }
    }

    fn render_nav_item(
        &self,
        id: &'static str,
        label: &'static str,
        icon_path: &'static str,
        page: SettingsPage,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let active = self.workbench.read(cx).settings_page() == page;
        let workbench = self.workbench.clone();
        #[cfg(unix)]
        let settings = cx.entity();
        h_flex()
            .id(id)
            .h(zpx(34.))
            .w_full()
            .pl(NAV_ITEM_INSET)
            .pr(SPACE_MD)
            .gap(ICON_TEXT_GAP)
            .items_center()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(active, |this| {
                this.bg(theme.sidebar_accent)
                    .text_color(theme.sidebar_accent_foreground)
            })
            .when(!active, |this| {
                this.text_color(theme.sidebar_foreground)
                    .hover(|style| style.bg(theme.sidebar_accent.opacity(0.55)))
            })
            .on_click(move |_, _, cx| {
                workbench.update(cx, |this, cx| this.select_settings_page(page, cx));
                #[cfg(unix)]
                if page == SettingsPage::Data {
                    settings.update(cx, |this, cx| {
                        this.archive_request(ArchiveRequest::LocalSessions, cx)
                    });
                }
            })
            .child(lead_slot(LEAD_BOX, icon(icon_path).with_size(NAV_ICON)))
            // 放大档位下侧栏可能比标签窄:单行截断,行高是定的,换成两行会压到下一项
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(FONT_BODY)
                    .font_medium()
                    .child(label),
            )
            .into_any_element()
    }

    fn render_sidebar(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let show_titlebar = cfg!(target_os = "macos")
            || matches!(window.window_decorations(), Decorations::Client { .. });

        // 侧栏随界面缩放放大,窗口不够宽时给内容区让位(与主窗的两条栏同一条规则)
        let scale = rails_factor(
            SETTINGS_SIDEBAR_W.0,
            window.viewport_size().width,
            crate::main_window::SETTINGS_MIN_SIZE.width,
        );
        v_flex()
            .w(px(SETTINGS_SIDEBAR_W.0 * scale))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .when(show_titlebar, |this| {
                this.child(TitleBar::new().h(SETTINGS_TITLEBAR_H))
            })
            .child(
                // 首字的字形中心压在红灯中心线上,与下面导航图标的中心同一条竖线
                sidebar_title(t("Settings"), window)
                    .pr(SPACE_LG)
                    .pt(SPACE_SM)
                    .pb(SPACE_XL)
                    .text_color(theme.sidebar_foreground),
            )
            // 放大档位下两组导航可能比窗口高:包进滚动容器。上面那组 flex_1 把下面那组
            // 顶到底;放不下时它不会被压到内容以下,于是溢出、可滚
            .child(
                v_flex()
                    .id("settings-nav-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .flex_1()
                            .px(NAV_EDGE)
                            .gap(zpx(2.))
                            .child(self.render_nav_item(
                                "settings-general-nav",
                                t("General"),
                                "icons/settings.svg",
                                SettingsPage::General,
                                cx,
                            ))
                            .child(self.render_nav_item(
                                "settings-appearance-nav",
                                t("Appearance"),
                                "icons/palette.svg",
                                SettingsPage::Appearance,
                                cx,
                            ))
                            .child(self.render_nav_item(
                                "settings-locations-nav",
                                t("Session locations"),
                                "icons/hard-drive.svg",
                                SettingsPage::Locations,
                                cx,
                            ))
                            .child(self.render_nav_item(
                                "settings-memory-locations-nav",
                                t("Memory locations"),
                                "icons/brain.svg",
                                SettingsPage::MemoryLocations,
                                cx,
                            ))
                            .child(self.render_nav_item(
                                "settings-remotes-nav",
                                t("Remote hosts"),
                                "icons/server.svg",
                                SettingsPage::Remotes,
                                cx,
                            ))
                            .child(self.render_nav_item(
                                "settings-connect-nav",
                                t("Connect"),
                                "icons/plug.svg",
                                SettingsPage::Connect,
                                cx,
                            ))
                            .when(cfg!(unix), |this| {
                                #[cfg(unix)]
                                {
                                    this.child(self.render_nav_item(
                                        "settings-company-nav",
                                        t("Company"),
                                        "icons/server.svg",
                                        SettingsPage::Company,
                                        cx,
                                    ))
                                }
                                #[cfg(not(unix))]
                                {
                                    this
                                }
                            })
                            .child(self.render_nav_item(
                                "settings-data-nav",
                                t("Data"),
                                "icons/database.svg",
                                SettingsPage::Data,
                                cx,
                            )),
                    )
                    .child(
                        v_flex()
                            .px(NAV_EDGE)
                            .pb(SPACE_SM)
                            .gap(zpx(2.))
                            .child(self.render_nav_item(
                                "settings-updates-nav",
                                t("Updates"),
                                "icons/download.svg",
                                SettingsPage::Updates,
                                cx,
                            ))
                            .child(self.render_nav_item(
                                "settings-about-nav",
                                t("About"),
                                "icons/info.svg",
                                SettingsPage::About,
                                cx,
                            )),
                    ),
            )
            .into_any_element()
    }

    /// General / Appearance 页的设置行:与 Data / Connect / Updates 同一张信息卡,只是矮
    /// 一档(72 是 Theme 行的用户定稿值),副行是 caption 级说明
    fn setting_row(
        title: &'static str,
        subtitle: impl IntoElement,
        control: impl IntoElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let caption = div()
            .text_size(FONT_CAPTION)
            .text_color(cx.theme().muted_foreground)
            .child(subtitle)
            .into_any_element();
        settings_info_card(
            title,
            vec![caption],
            control.into_any_element(),
            zpx(72.),
            cx,
        )
        .into_any_element()
    }

    /// 语言选择:System + English + 装好的语言包。选项数量随语言包增减,
    /// 所以是下拉而不是 Theme 那样的分段控件
    fn language_control(&self) -> AnyElement {
        // 直接读全局:镜像成字段就要在每个切换点写回,而 `apply_language`
        // 改的是全局(appearance 那个字段正是这么漂的)
        let current = crate::i18n::preference().map(|locale| locale.tag);
        let label = current.map_or(t("System"), |tag| {
            crate::i18n::available()
                .iter()
                .find(|locale| locale.tag == tag)
                .map_or(t("System"), |locale| locale.name)
        });
        select_control("settings-language", label, Zpx(160.), move |mut menu| {
            // 选项只在菜单打开时才需要,`available()` 又是 'static 切片
            // ——留在闭包里就不必每帧建一个 Vec 再 clone 一份进来
            let options = std::iter::once((None, t("System"))).chain(
                crate::i18n::available()
                    .iter()
                    .map(|locale| (Some(locale.tag), locale.name)),
            );
            for (tag, name) in options {
                menu = menu.item(PopupMenuItem::new(name).checked(tag == current).on_click(
                    move |_, window, cx| {
                        if let Err(error) = crate::i18n::set_language(tag, cx) {
                            window.push_notification(
                                gpui_component::notification::Notification::error(crate::tf!(
                                    "Couldn't save language: {}",
                                    error
                                )),
                                cx,
                            );
                        }
                    },
                ));
            }
            menu
        })
    }

    /// 界面缩放档位:与 ⌘+ / ⌘− / ⌘0、显示菜单是同一个设置。档位多,与语言一样用下拉
    fn zoom_control(&self) -> AnyElement {
        let current = crate::ui_zoom::percent();
        select_control(
            "settings-zoom",
            crate::ui_zoom::label(current),
            Zpx(120.),
            move |mut menu| {
                for level in crate::ui_zoom::LEVELS {
                    menu = menu.item(
                        PopupMenuItem::new(crate::ui_zoom::label(level))
                            .checked(level == current)
                            .on_click(move |_, _, cx| crate::ui_zoom::change(level, cx)),
                    );
                }
                menu
            },
        )
    }

    fn appearance_button(
        &self,
        id: &'static str,
        label: &'static str,
        preference: AppearancePreference,
        cx: &Context<Self>,
    ) -> Button {
        let theme = cx.theme();
        let selected = self.appearance == preference;
        Button::new(id)
            .custom(
                ButtonCustomVariant::new(cx)
                    .color(theme.transparent)
                    .foreground(if selected {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .hover(theme.secondary_hover)
                    .active(theme.popover),
            )
            .small()
            .w(zpx(64.))
            .rounded(RADIUS_BUTTON)
            .label(label)
            .selected(selected)
            .when(selected, |this| this.shadow_xs())
            .on_click(cx.listener(move |this, _, window, cx| {
                match theme::set_appearance(preference, Some(window), cx) {
                    Ok(()) => {
                        this.appearance = preference;
                        cx.notify();
                    }
                    Err(error) => window.push_notification(
                        gpui_component::notification::Notification::error(crate::tf!(
                            "Couldn't save appearance: {}",
                            error
                        )),
                        cx,
                    ),
                }
            }))
    }

    /// 设置各页(Session / Memory locations 与 Remote hosts 之外)的骨架:页头 + 可滚动的
    /// 内容列(界面放大后卡片会换行变高,一屏放不下)
    fn rows_page(
        id: &'static str,
        title: &'static str,
        subtitle: &'static str,
        gap: Zpx,
        rows: impl IntoIterator<Item = AnyElement>,
        cx: &App,
    ) -> AnyElement {
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(cx.theme().background)
            .child(settings_page_header(title, subtitle, cx))
            .child(
                v_flex()
                    .id(id)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(SPACE_XXL)
                    .pb(SPACE_XXL)
                    .gap(gap)
                    .children(rows),
            )
            .into_any_element()
    }

    fn render_general(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let rows = [Self::setting_row(
            t("Language"),
            t("Follow the system language, or pick one."),
            self.language_control(),
            cx,
        )];
        Self::rows_page(
            "settings-general-scroll",
            t("General"),
            t("Choose the language Wake uses."),
            SPACE_MD,
            rows,
            cx,
        )
    }

    /// 外观与界面缩放(2026-10-08 用户定:自成一页,不放 General)
    fn render_appearance(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let modes = h_flex()
            .h(BUTTON_SM_H + zpx(4.))
            .p(zpx(2.))
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(self.appearance_button(
                "appearance-system",
                t("System"),
                AppearancePreference::System,
                cx,
            ))
            .child(self.appearance_button(
                "appearance-light",
                t("Light"),
                AppearancePreference::Light,
                cx,
            ))
            .child(self.appearance_button(
                "appearance-dark",
                t("Dark"),
                AppearancePreference::Dark,
                cx,
            ));
        // 快捷键自成一段、不在中间断行:gpui 在每个符号前都允许折行,窄的时候会把
        // "⌘" 和 "+" 拆到两行。放不下就整段换到下一行
        let zoom_caption = h_flex()
            .w_full()
            .flex_wrap()
            .gap_x(zpx(4.))
            .child(t("Make text and controls larger or smaller."))
            .child(div().whitespace_nowrap().child(crate::ui_zoom::key_hints()));
        let rows = [
            Self::setting_row(
                t("Theme"),
                t("Follow the system or keep Wake light or dark."),
                modes,
                cx,
            ),
            Self::setting_row(t("Zoom"), zoom_caption, self.zoom_control(), cx),
        ];
        Self::rows_page(
            "settings-appearance-scroll",
            t("Appearance"),
            t("Customize how Wake looks and reads."),
            SPACE_MD,
            rows,
            cx,
        )
    }

    #[cfg(unix)]
    fn prompt_company_export(
        &mut self,
        project_id: String,
        publication_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.archive_busy {
            return;
        }
        let start = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let suggested = format!("company-{}-dataset", publication_id);
        let prompt = cx.prompt_for_new_path(&start, Some(&suggested));
        let view = cx.entity();
        self.archive_busy = true;
        cx.notify();
        window
            .spawn(cx, async move |cx| {
                let path = match prompt.await {
                    Ok(Ok(Some(path))) => path,
                    _ => {
                        let _ = view.update(cx, |this, cx| {
                            this.archive_busy = false;
                            cx.notify();
                        });
                        return;
                    }
                };
                let destination = path.to_string_lossy().into_owned();
                let result = cx
                    .background_spawn(async move {
                        crate::local_archive::request(&ArchiveRequest::CompanyExport {
                            project_id,
                            publication_id,
                            destination,
                        })
                    })
                    .await;
                let _ = view.update(cx, |this, cx| {
                    this.archive_busy = false;
                    cx.notify();
                });
                cx.update(|window, cx| {
                    window.push_notification(
                        match result {
                            Ok(_) => gpui_component::notification::Notification::success(
                                crate::tf!("Exported to {}", path.display()),
                            ),
                            Err(error) => gpui_component::notification::Notification::error(
                                crate::tf!("Export failed: {}", error),
                            ),
                        },
                        cx,
                    );
                })
                .ok();
            })
            .detach();
    }

    #[cfg(unix)]
    fn relocate_archive_data(&mut self, path: String, cx: &mut Context<Self>) {
        if self.archive_busy {
            return;
        }
        let selected = path.trim().to_string();
        if selected.is_empty() {
            self.archive_error = Some(t("Enter a new absolute archive data directory").into());
            cx.notify();
            return;
        }
        if self.archive_relocate_pending.as_deref() != Some(selected.as_str()) {
            self.archive_relocate_pending = Some(selected);
            self.archive_error = None;
            cx.notify();
            return;
        }
        self.archive_relocate_pending = None;
        self.archive_busy = true;
        self.archive_error = None;
        cx.notify();
        let work = cx.background_spawn(async move {
            crate::local_archive::relocate_data(std::path::Path::new(&selected))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.archive_busy = false;
                match result {
                    Ok(response) => {
                        this.archive = Some(response);
                        this.workbench.update(cx, |workbench, cx| {
                            workbench.archive_sources_changed(cx);
                            workbench.archive_local_state_changed(cx);
                        });
                        this.archive_request(ArchiveRequest::LocalSessions, cx);
                    }
                    Err(error) => this.archive_error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn archive_request(&mut self, request: ArchiveRequest, cx: &mut Context<Self>) {
        if self.archive_busy {
            return;
        }
        if matches!(request, ArchiveRequest::PreviewShare { .. }) {
            self.share_preview = None;
            self.share_excluded.clear();
        }
        self.archive_busy = true;
        self.archive_error = None;
        cx.notify();
        let sources_changed = !matches!(
            request,
            ArchiveRequest::Sources
                | ArchiveRequest::LocalSessions
                | ArchiveRequest::LocalHide { .. }
                | ArchiveRequest::LocalUnhide { .. }
                | ArchiveRequest::LocalDelete { .. }
                | ArchiveRequest::LocalRecollect { .. }
                | ArchiveRequest::Scan
                | ArchiveRequest::PreviewShare { .. }
                | ArchiveRequest::CompanyStatus
                | ArchiveRequest::CompanyLogin { .. }
                | ArchiveRequest::CompanyProjects
                | ArchiveRequest::CompanyPublications { .. }
                | ArchiveRequest::CompanyDetail { .. }
                | ArchiveRequest::CompanySearch { .. }
                | ArchiveRequest::CompanyValidate { .. }
                | ArchiveRequest::CompanyConfirmShare { .. }
                | ArchiveRequest::CompanyReconfirmShare { .. }
                | ArchiveRequest::CompanyWithdraw { .. }
                | ArchiveRequest::CompanyReshare { .. }
                | ArchiveRequest::CompanyManualInclude { .. }
                | ArchiveRequest::CompanyExclude { .. }
                | ArchiveRequest::CompanySyncNow
                | ArchiveRequest::CompanyBindingState { .. }
                | ArchiveRequest::CompanyLogout
        );
        let company_login = matches!(request, ArchiveRequest::CompanyLogin { .. });
        let local_state_changed = matches!(
            request,
            ArchiveRequest::LocalHide { .. }
                | ArchiveRequest::LocalUnhide { .. }
                | ArchiveRequest::LocalDelete { .. }
                | ArchiveRequest::LocalRecollect { .. }
        );
        let company_logout = matches!(request, ArchiveRequest::CompanyLogout);
        let company_projects = matches!(request, ArchiveRequest::CompanyProjects);
        let publications_project = match &request {
            ArchiveRequest::CompanyPublications { project_id } => Some(project_id.clone()),
            _ => None,
        };
        let company_detail = matches!(request, ArchiveRequest::CompanyDetail { .. });
        let requested_detail_id = match &request {
            ArchiveRequest::CompanyDetail { publication_id } => Some(publication_id.clone()),
            _ => None,
        };
        let company_search = matches!(request, ArchiveRequest::CompanySearch { .. });
        let company_confirm = matches!(
            request,
            ArchiveRequest::CompanyConfirmShare { .. }
                | ArchiveRequest::CompanyReconfirmShare { .. }
        );
        let company_withdraw = matches!(request, ArchiveRequest::CompanyWithdraw { .. });
        let company_reshare = matches!(request, ArchiveRequest::CompanyReshare { .. });
        let company_manual_include = matches!(request, ArchiveRequest::CompanyManualInclude { .. });
        let company_exclude = matches!(request, ArchiveRequest::CompanyExclude { .. });
        let validated_project = match &request {
            ArchiveRequest::CompanyValidate { project_id, .. } => Some(project_id.clone()),
            _ => None,
        };
        let validated_detail = matches!(
            &request,
            ArchiveRequest::CompanyValidate {
                publication_id: Some(_),
                ..
            }
        );
        let company_request = company_login
            || company_logout
            || company_projects
            || publications_project.is_some()
            || company_detail
            || matches!(request, ArchiveRequest::CompanyExport { .. })
            || company_search
            || matches!(
                request,
                ArchiveRequest::CompanyValidate { .. }
                    | ArchiveRequest::CompanyConfirmShare { .. }
                    | ArchiveRequest::CompanyReconfirmShare { .. }
                    | ArchiveRequest::CompanyWithdraw { .. }
                    | ArchiveRequest::CompanyReshare { .. }
                    | ArchiveRequest::CompanyManualInclude { .. }
                    | ArchiveRequest::CompanyExclude { .. }
                    | ArchiveRequest::CompanySyncNow
                    | ArchiveRequest::CompanyBindingState { .. }
            );
        let view_generation = self.company_view_generation;
        let task = cx.background_spawn(async move { crate::local_archive::request(&request) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.archive_busy = false;
                if company_request
                    && !company_login
                    && !company_logout
                    && view_generation != this.company_view_generation
                {
                    if this.company_page_open && this.company_status.is_some() {
                        this.archive_request(
                            ArchiveRequest::CompanyValidate {
                                project_id: None,
                                publication_id: None,
                            },
                            cx,
                        );
                    }
                    return;
                }
                match result {
                    Ok(response) => {
                        this.company_status = response.company_status.clone();
                        this.company_bindings = response.company_bindings.clone();
                        this.company_uploads = response.company_uploads.clone();
                        this.company_suppressed = response.company_suppressed.clone();
                        this.company_exclusions = response.company_exclusions.clone();
                        if response
                            .company_sync
                            .as_ref()
                            .is_some_and(|sync| sync.resync_required)
                        {
                            this.company_projects.clear();
                            this.company_publications.clear();
                            this.company_detail = None;
                            this.company_search_results = None;
                        }
                        if company_logout || company_login {
                            this.company_active_project = None;
                            this.company_presence = None;
                            this.company_cancel_pending = None;
                            this.company_publications.clear();
                            this.company_detail = None;
                            this.company_detail_id = None;
                            this.company_search_results = None;
                        }
                        if company_logout {
                            this.company_projects.clear();
                            this.company_presence = None;
                        } else if company_projects
                            || validated_project.is_some()
                            || !response.company_projects.is_empty()
                        {
                            this.company_projects = response.company_projects.clone();
                            if company_projects {
                                this.company_presence = response.company_presence.clone();
                            }
                        }
                        if let Some(Some(_)) = &validated_project {
                            this.company_publications = response.company_publications.clone();
                        }
                        if validated_detail {
                            this.company_detail = response.company_detail.clone();
                        }
                        if let Some(project_id) = &publications_project {
                            this.company_active_project = Some(project_id.clone());
                            this.company_publications = response.company_publications.clone();
                            this.company_detail = None;
                            this.company_detail_id = None;
                            this.company_search_results = None;
                        }
                        if company_detail {
                            this.company_detail = response.company_detail.clone();
                            this.company_detail_id = requested_detail_id;
                        }
                        if company_search {
                            this.company_search_results = response.company_search_results.clone();
                        }
                        if company_confirm {
                            this.share_target_project = None;
                            this.share_preview = None;
                            this.share_excluded.clear();
                        }
                        if company_withdraw {
                            this.company_publications = response.company_publications.clone();
                            this.company_detail = None;
                            this.company_detail_id = None;
                            this.withdraw_pending = None;
                        }
                        if company_reshare || company_manual_include || company_exclude {
                            this.share_preview = None;
                            this.share_target_project = None;
                        }
                        if let Some(preview) = &response.share_preview {
                            this.share_preview = Some(preview.clone());
                        }
                        this.archive_error =
                            (!response.warnings.is_empty()).then(|| response.warnings.join("; "));
                        this.archive = Some(response);
                        if local_state_changed {
                            this.local_delete_pending = None;
                            this.workbench.update(cx, |workbench, cx| {
                                workbench.archive_local_state_changed(cx)
                            });
                        }
                        if company_login {
                            this.archive_request(ArchiveRequest::CompanyProjects, cx);
                        }
                        if sources_changed {
                            this.workbench
                                .update(cx, |workbench, cx| workbench.archive_sources_changed(cx));
                        }
                    }
                    Err(error) => {
                        this.archive_error = Some(error.to_string());
                        if company_request {
                            this.company_projects.clear();
                            this.company_presence = None;
                            this.company_active_project = None;
                            this.company_publications.clear();
                            this.company_detail = None;
                            this.company_detail_id = None;
                            this.company_search_results = None;
                            if let Some(status) = &mut this.company_status {
                                status.state =
                                    if error.to_string().contains("recovery isolation") {
                                        "recovery_isolated"
                                    } else {
                                        "offline_or_unauthorized"
                                    }
                                    .into();
                            }
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    #[cfg(unix)]
    fn render_share_preview(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let mut rows = vec![section_title(t("Company sharing preview"), cx)
            .pt(SPACE_MD)
            .into_any_element()];
        let selected = self
            .workbench
            .read(cx)
            .selected_project_directory()
            .map(str::to_owned);
        let Some(directory) = selected else {
            rows.push(
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .child(t(
                        "Select a local project in the library to preview its sessions.",
                    ))
                    .into_any_element(),
            );
            return rows;
        };
        let action_directory = directory.clone();
        let preview_button = settings_button(
            Button::new("company-share-preview")
                .label(t("Preview sessions"))
                .disabled(self.archive_busy),
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.archive_request(
                ArchiveRequest::PreviewShare {
                    directory: action_directory.clone(),
                },
                cx,
            );
        }));
        rows.push(
            settings_info_card(
                t("Selected local project"),
                vec![
                    div()
                        .text_size(FONT_CAPTION)
                        .text_color(theme.muted_foreground)
                        .child(tilde_path(&directory))
                        .into_any_element(),
                    div()
                        .text_size(FONT_CAPTION)
                        .text_color(theme.muted_foreground)
                        .child(t("Preview only. No company binding or upload is created."))
                        .into_any_element(),
                ],
                preview_button.into_any_element(),
                zpx(96.),
                cx,
            )
            .into_any_element(),
        );
        if let Some(preview) = &self.share_preview {
            rows.push(
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .child(crate::tf!(
                        "{} complete sessions · {} unclassified · {} outside this directory",
                        preview.candidates.len(),
                        preview.unclassified_sessions,
                        preview.outside_directory_sessions
                    ))
                    .into_any_element(),
            );
            rows.push(
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.danger)
                    .child(t("A complete session may discuss other directories or projects. Review each session before sharing."))
                    .into_any_element(),
            );
            for candidate in &preview.candidates {
                rows.push(
                    settings_info_card(
                        candidate.title.clone(),
                        vec![div()
                            .text_size(FONT_CAPTION)
                            .text_color(theme.muted_foreground)
                            .child(crate::tf!(
                                "{} · {} revisions · {}",
                                candidate.agent,
                                candidate.revision_count,
                                tilde_path(&candidate.initial_working_directory)
                            ))
                            .into_any_element()],
                        div().into_any_element(),
                        zpx(64.),
                        cx,
                    )
                    .into_any_element(),
                );
            }
        }
        rows
    }

    #[cfg(unix)]
    fn company_message_card(message: &serde_json::Value, title: String, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let mut content = Vec::<AnyElement>::new();
        let text = message.get("text").and_then(|v| v.as_str()).unwrap_or("");
        content.push(
            div()
                .text_size(FONT_CAPTION)
                .text_color(theme.foreground)
                .child(text.to_owned())
                .into_any_element(),
        );
        if let Some(thinking) = message
            .get("thinking")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            content.push(
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .child(format!("{}: {thinking}", t("Thinking")))
                    .into_any_element(),
            );
        }
        if let Some(calls) = message.get("tool_calls").and_then(|v| v.as_array()) {
            for call in calls {
                let name = call.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
                let input = call
                    .get("input")
                    .and_then(|v| v.as_str())
                    .or_else(|| call.get("input_preview").and_then(|v| v.as_str()))
                    .unwrap_or("");
                let output = call.get("output").and_then(|v| v.as_str()).unwrap_or("");
                content.push(
                    div()
                        .text_size(FONT_CAPTION)
                        .text_color(theme.muted_foreground)
                        .child(format!("{name}\n{input}\n{output}"))
                        .into_any_element(),
                );
            }
        }
        if let Some(images) = message.get("images").and_then(|v| v.as_array()) {
            let mut remaining_bytes = 64 * 1024 * 1024;
            let mut remaining_pixels = 96_000_000;
            let mut unavailable = 0;
            for image in images {
                let attachment =
                    serde_json::from_value::<wake_core::models::ImageAttachment>(image.clone());
                let Ok(attachment) = attachment else {
                    unavailable += 1;
                    continue;
                };
                if attachment.bytes.len() > remaining_bytes {
                    unavailable += 1;
                    continue;
                }
                let preview =
                    crate::workbench::image_format_of(&attachment.media_type).and_then(|format| {
                        crate::workbench::image_probe(&attachment.bytes, format)
                            .map(|probe| (format, probe))
                    });
                let Some((format, probe)) = preview else {
                    unavailable += 1;
                    continue;
                };
                if probe.decoded_pixels > remaining_pixels {
                    unavailable += 1;
                    continue;
                }
                remaining_bytes -= attachment.bytes.len();
                remaining_pixels -= probe.decoded_pixels;
                let scale = (420. / probe.dims.0 as f32)
                    .min(240. / probe.dims.1 as f32)
                    .min(1.);
                let preview = gpui::Image::from_bytes(format, attachment.bytes);
                content.push(
                    gpui::img(std::sync::Arc::new(preview))
                        .w(zpx(probe.dims.0 as f32 * scale))
                        .h(zpx(probe.dims.1 as f32 * scale))
                        .into_any_element(),
                );
            }
            if unavailable > 0 {
                content.push(
                    div()
                        .text_size(FONT_CAPTION)
                        .text_color(theme.muted_foreground)
                        .child(format!("{}: {unavailable}", t("Image preview unavailable")))
                        .into_any_element(),
                );
            }
        }
        if message.get("truncated").and_then(|v| v.as_bool()) == Some(true) {
            content.push(
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.danger)
                    .child(t("Native message was truncated"))
                    .into_any_element(),
            );
        }
        settings_info_card(title, content, div().into_any_element(), zpx(76.), cx)
            .into_any_element()
    }

    #[cfg(unix)]
    fn render_company(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(status) = &self.company_status {
            rows.push(
                settings_info_card(
                    t("Current company connection"),
                    vec![
                        div()
                            .text_size(FONT_CAPTION)
                            .text_color(theme.muted_foreground)
                            .child(format!("{} · {}", status.username, status.server_url))
                            .into_any_element(),
                        div()
                            .text_size(FONT_CAPTION)
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} · {}",
                                match status.state.as_str() {
                                    "recovery_isolated" => t("Recovery isolation in progress"),
                                    "instance_changed" => t("Connected to another company instance. Confirm account and sharing again."),
                                    "restore_changed" => t("Company data was restored. Confirm recovery sync before sharing again."),
                                    "confirmation_required" => t("Confirm company connection and sharing again."),
                                    _ => &status.state,
                                },
                                status.server_instance_id
                            ))
                            .into_any_element(),
                    ],
                    h_flex()
                        .gap(SPACE_SM)
                        .child(
                            settings_button(
                                Button::new("company-refresh-projects")
                                    .label(t("Refresh projects"))
                                    .disabled(self.archive_busy),
                                cx,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.archive_request(ArchiveRequest::CompanyProjects, cx)
                            })),
                        )
                        .child(
                            settings_button(
                                Button::new("company-logout")
                                    .label(t("Sign out"))
                                    .disabled(self.archive_busy),
                                cx,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.archive_request(ArchiveRequest::CompanyLogout, cx)
                            })),
                        )
                        .into_any_element(),
                    zpx(96.),
                    cx,
                )
                .into_any_element(),
            );
            if let Some(presence) = &self.company_presence {
                let registered = presence
                    .get("registered_devices")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let online = presence
                    .get("online_devices")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let accounts = presence
                    .get("enabled_accounts")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let mut details = vec![div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{}: {registered} · {}: {online} · {}: {accounts}",
                        t("Registered devices"),
                        t("Online devices"),
                        t("Enabled accounts")
                    ))
                    .into_any_element()];
                if let Some(devices) = presence
                    .get("devices")
                    .and_then(serde_json::Value::as_array)
                {
                    for device in devices {
                        let user = device
                            .get("username")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("");
                        let label = device
                            .get("label")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("");
                        let state = if device.get("online").and_then(serde_json::Value::as_bool)
                            == Some(true)
                        {
                            t("Online")
                        } else if device.get("revoked").and_then(serde_json::Value::as_bool)
                            == Some(true)
                        {
                            t("Revoked")
                        } else {
                            t("Offline")
                        };
                        details.push(
                            div()
                                .text_size(FONT_CAPTION)
                                .text_color(theme.muted_foreground)
                                .child(format!("{user} · {label} · {state}"))
                                .into_any_element(),
                        );
                    }
                }
                rows.push(
                    settings_info_card(
                        t("Company devices"),
                        details,
                        settings_button(
                            Button::new("company-refresh-presence")
                                .label(t("Refresh"))
                                .disabled(self.archive_busy),
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.archive_request(ArchiveRequest::CompanyProjects, cx)
                        }))
                        .into_any_element(),
                        zpx(64.),
                        cx,
                    )
                    .into_any_element(),
                );
            }
            for (ix, project) in self.company_projects.iter().enumerate() {
                let project_id = project.id.clone();
                let share_project = project.id.clone();
                let local_directory = self
                    .workbench
                    .read(cx)
                    .selected_project_directory()
                    .map(str::to_owned);
                rows.push(
                    settings_info_card(
                        project.name.clone(),
                        vec![div()
                            .text_size(FONT_CAPTION)
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} · {}",
                                project.role,
                                if project.archived {
                                    t("Archived").to_string()
                                } else {
                                    t("Active").to_string()
                                }
                            ))
                            .into_any_element()],
                        h_flex()
                            .gap(SPACE_SM)
                            .child(
                                settings_button(
                                    Button::new(("company-project-view", ix))
                                        .label(t("Open project"))
                                        .disabled(self.archive_busy),
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.archive_request(
                                            ArchiveRequest::CompanyPublications {
                                                project_id: project_id.clone(),
                                            },
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .when(
                                local_directory.is_some()
                                    && !project.archived
                                    && matches!(project.role.as_str(), "manager" | "member"),
                                |row| {
                                    let directory = local_directory.clone().unwrap();
                                    row.child(
                                        settings_button(
                                            Button::new(("company-project-share", ix))
                                                .label(t("Review sharing"))
                                                .disabled(self.archive_busy),
                                            cx,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.share_target_project =
                                                    Some(share_project.clone());
                                                this.share_history_mode = "new".into();
                                                this.archive_request(
                                                    ArchiveRequest::PreviewShare {
                                                        directory: directory.clone(),
                                                    },
                                                    cx,
                                                );
                                            }),
                                        ),
                                    )
                                },
                            )
                            .into_any_element(),
                        zpx(64.),
                        cx,
                    )
                    .into_any_element(),
                );
            }
            if let (Some(target), Some(preview)) = (&self.share_target_project, &self.share_preview)
            {
                let preview_binding = self.company_bindings.iter().find(|binding| {
                    binding.server_instance_id == status.server_instance_id
                        && binding.restore_epoch == status.restore_epoch
                        && binding.state != "cancelled"
                        && binding.project_id == *target
                        && binding.user_id == status.user_id
                        && binding.device_id == status.device_id
                        && binding.local_directory == preview.directory
                });
                let reconnect_binding =
                    preview_binding.filter(|binding| binding.state == "suspended");
                let needs_confirmation = preview_binding.is_none() || reconnect_binding.is_some();
                if let Some(project) = self
                    .company_projects
                    .iter()
                    .find(|project| &project.id == target)
                {
                    rows.push(
                        section_title(
                            if !needs_confirmation {
                                t("Review sharing")
                            } else {
                                t("Confirm company sharing")
                            },
                            cx,
                        )
                        .pt(SPACE_MD)
                        .into_any_element(),
                    );
                    rows.push(settings_info_card(project.name.clone(), vec![
                        div().text_size(FONT_CAPTION).text_color(theme.muted_foreground)
                            .child(format!("{} · {}", status.username, status.server_url)).into_any_element(),
                        div().text_size(FONT_CAPTION).text_color(theme.muted_foreground)
                            .child(tilde_path(&preview.directory)).into_any_element(),
                        div().text_size(FONT_CAPTION).text_color(theme.danger)
                            .child(t("A complete session may discuss other directories or projects. Review each session before sharing.")).into_any_element(),
                        div().text_size(FONT_CAPTION).text_color(theme.muted_foreground)
                            .child(t("Sharing includes raw events, tool output and archived attachments for each included session.")).into_any_element(),
                    ], div().into_any_element(), zpx(124.), cx).into_any_element());
                    if reconnect_binding.is_some() {
                        rows.push(div().text_size(FONT_CAPTION).text_color(theme.danger)
                            .child(t("The old binding will be closed on the server before a new binding starts. Existing company copies remain until withdrawn separately."))
                            .into_any_element());
                    }
                    if needs_confirmation {
                        rows.push(
                            h_flex()
                                .gap(SPACE_SM)
                                .child(
                                    settings_button(
                                        Button::new("company-share-mode-new")
                                            .label(t("Only new sessions"))
                                            .selected(self.share_history_mode == "new"),
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.share_history_mode = "new".into();
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    settings_button(
                                        Button::new("company-share-mode-all")
                                            .label(t("Existing and new sessions"))
                                            .selected(self.share_history_mode == "all"),
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.share_history_mode = "all".into();
                                            cx.notify();
                                        },
                                    )),
                                )
                                .into_any_element(),
                        );
                        rows.push(div().text_size(FONT_CAPTION).text_color(theme.muted_foreground)
                        .child(if self.share_history_mode == "new" {
                            t("Existing sessions stay local, including later edits. Unknown creation time needs manual inclusion.")
                        } else {
                            t("All listed sessions and their complete readable history will be shared unless excluded.")
                        }).into_any_element());
                    }
                    for (ix, candidate) in preview.candidates.iter().enumerate() {
                        let key = candidate.source_key.clone();
                        let prior_projects = self
                            .company_uploads
                            .iter()
                            .filter(|upload| {
                                upload.source_key == key
                                    && upload.last_confirmed_revision_id.is_some()
                            })
                            .filter_map(|upload| {
                                self.company_bindings
                                    .iter()
                                    .find(|binding| binding.binding_id == upload.binding_id)
                            })
                            .filter(|binding| binding.project_id != *target)
                            .map(|binding| {
                                self.company_projects
                                    .iter()
                                    .find(|project| project.id == binding.project_id)
                                    .map_or_else(
                                        || binding.project_id.clone(),
                                        |project| project.name.clone(),
                                    )
                            })
                            .collect::<std::collections::BTreeSet<_>>();
                        let excluded = self.share_excluded.contains(&key);
                        let suppressed = self
                            .company_suppressed
                            .iter()
                            .any(|item| item.project_id == *target && item.source_key == key);
                        let active_binding =
                            preview_binding.filter(|binding| binding.state == "active");
                        let binding_active = active_binding.is_some();
                        let persisted_excluded = preview_binding.is_some_and(|binding| {
                            binding.state != "suspended" && {
                                self.company_exclusions.iter().any(|item| {
                                    item.binding_id == binding.binding_id && item.source_key == key
                                })
                            }
                        });
                        let already_included = active_binding.is_some_and(|binding| {
                            self.company_uploads.iter().any(|item| {
                                item.binding_id == binding.binding_id && item.source_key == key
                            })
                        });
                        let action =
                            if persisted_excluded {
                                settings_button(
                                    Button::new(("company-excluded-session", ix))
                                        .label(
                                            if preview_binding
                                                .is_some_and(|binding| binding.state == "active")
                                            {
                                                t("Excluded from future uploads")
                                            } else {
                                                t("Awaiting server scope confirmation")
                                            },
                                        )
                                        .disabled(true),
                                    cx,
                                )
                                .into_any_element()
                            } else if suppressed {
                                let input = agent_cospace_daemon::connection::ReshareInput {
                                    project_id: target.clone(),
                                    local_directory: preview.directory.clone(),
                                    source_key: key.clone(),
                                    preview_snapshot_id: preview.snapshot_id.clone(),
                                };
                                settings_button(
                                    Button::new(("company-reshare-session", ix))
                                        .label(t("Confirm re-share"))
                                        .disabled(self.archive_busy || !binding_active),
                                    cx,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.archive_request(
                                        ArchiveRequest::CompanyReshare {
                                            input: input.clone(),
                                        },
                                        cx,
                                    );
                                }))
                                .into_any_element()
                            } else if active_binding
                                .is_some_and(|binding| binding.history_mode == "new")
                                && !already_included
                            {
                                let input = agent_cospace_daemon::connection::ManualIncludeInput {
                                    project_id: target.clone(),
                                    local_directory: preview.directory.clone(),
                                    source_key: key.clone(),
                                    preview_snapshot_id: preview.snapshot_id.clone(),
                                };
                                settings_button(
                                    Button::new(("company-manual-include", ix))
                                        .label(t("Confirm full-history sharing"))
                                        .disabled(self.archive_busy || excluded),
                                    cx,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.archive_request(
                                        ArchiveRequest::CompanyManualInclude {
                                            input: input.clone(),
                                        },
                                        cx,
                                    );
                                }))
                                .into_any_element()
                            } else if binding_active {
                                let input = agent_cospace_daemon::connection::ExcludeInput {
                                    project_id: target.clone(),
                                    local_directory: preview.directory.clone(),
                                    source_key: key.clone(),
                                    preview_snapshot_id: preview.snapshot_id.clone(),
                                };
                                settings_button(
                                    Button::new(("company-exclude-future", ix))
                                        .label(t("Exclude future uploads"))
                                        .disabled(self.archive_busy),
                                    cx,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.archive_request(
                                        ArchiveRequest::CompanyExclude {
                                            input: input.clone(),
                                        },
                                        cx,
                                    );
                                }))
                                .into_any_element()
                            } else if !needs_confirmation {
                                settings_button(
                                    Button::new(("company-wait-binding", ix))
                                        .label(t("Review after sharing resumes"))
                                        .disabled(true),
                                    cx,
                                )
                                .into_any_element()
                            } else {
                                settings_button(
                                    Button::new(("company-exclude-session", ix))
                                        .label(if excluded { t("Include") } else { t("Exclude") }),
                                    cx,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.share_excluded.insert(key.clone()) {
                                        this.share_excluded.remove(&key);
                                    }
                                    cx.notify();
                                }))
                                .into_any_element()
                            };
                        rows.push(
                            settings_info_card(
                                candidate.title.clone(),
                                vec![div()
                                    .text_size(FONT_CAPTION)
                                    .text_color(theme.muted_foreground)
                                    .child(format!(
                                        "{} · {}",
                                        candidate.agent, candidate.revision_count
                                    ))
                                    .into_any_element(),
                                    div().text_size(FONT_CAPTION).text_color(if suppressed { theme.danger } else { theme.muted_foreground })
                                        .child(if suppressed { t("Withdrawn: automatic sharing is blocked. Review the whole session before re-sharing.") } else { "" })
                                        .into_any_element(),
                                    div().text_size(FONT_CAPTION).text_color(theme.danger)
                                        .child(if prior_projects.is_empty() { String::new() } else {
                                            crate::tf!("Previously published to {}. That copy remains unless separately withdrawn; sharing here also publishes the complete session to this project.", prior_projects.into_iter().collect::<Vec<_>>().join(", "))
                                        })
                                        .into_any_element()],
                                action,
                                zpx(148.),
                                cx,
                            )
                            .into_any_element(),
                        );
                    }
                    if needs_confirmation {
                        let project_id = target.clone();
                        let directory = preview.directory.clone();
                        let preview_snapshot_id = preview.snapshot_id.clone();
                        let old_binding_id =
                            reconnect_binding.map(|binding| binding.binding_id.clone());
                        rows.push(
                            settings_primary_button(
                                Button::new("company-confirm-share")
                                    .label(if old_binding_id.is_some() {
                                        t("Reconfirm company sharing")
                                    } else {
                                        t("Confirm company sharing")
                                    })
                                    .disabled(self.archive_busy),
                                cx,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut excluded_source_keys =
                                    this.share_excluded.iter().cloned().collect::<Vec<_>>();
                                excluded_source_keys.sort();
                                let input = agent_cospace_daemon::connection::ConfirmShareInput {
                                    project_id: project_id.clone(),
                                    local_directory: directory.clone(),
                                    history_mode: this.share_history_mode.clone(),
                                    excluded_source_keys,
                                    preview_snapshot_id: preview_snapshot_id.clone(),
                                };
                                let request = if let Some(old_binding_id) = &old_binding_id {
                                    ArchiveRequest::CompanyReconfirmShare {
                                        old_binding_id: old_binding_id.clone(),
                                        input,
                                    }
                                } else {
                                    ArchiveRequest::CompanyConfirmShare { input }
                                };
                                this.archive_request(request, cx);
                            }))
                            .into_any_element(),
                        );
                    } else {
                        rows.push(
                            div()
                                .text_size(FONT_CAPTION)
                                .text_color(theme.muted_foreground)
                                .child(t(
                                    "Existing company copies remain until withdrawn separately.",
                                ))
                                .into_any_element(),
                        );
                    }
                }
            }
            for (binding_ix, binding) in self
                .company_bindings
                .iter()
                .filter(|binding| {
                    binding.server_instance_id == status.server_instance_id
                        && binding.user_id == status.user_id
                        && binding.device_id == status.device_id
                })
                .enumerate()
            {
                let binding_id = binding.binding_id.clone();
                let reconnect_project_id = binding.project_id.clone();
                let reconnect_directory = binding.local_directory.clone();
                let project_archived = self
                    .company_projects
                    .iter()
                    .any(|project| project.id == binding.project_id && project.archived);
                let cancel_binding_id = binding.binding_id.clone();
                let cancel_armed =
                    self.company_cancel_pending.as_deref() == Some(binding.binding_id.as_str());
                let target_state = if binding.state == "active" {
                    "paused"
                } else {
                    "active"
                }
                .to_owned();
                let can_transition = matches!(binding.state.as_str(), "active" | "paused");
                let state_label = match binding.state.as_str() {
                    "active" => t("Sharing active"),
                    "paused" => t("Sharing paused"),
                    "pending_pause" => t("Waiting for server to pause"),
                    "pending_resume" => t("Waiting for server to resume"),
                    "pending_cancel" => t("Waiting for server to cancel"),
                    "cancelled" => t("Binding cancelled"),
                    "suspended" if project_archived => {
                        t("Project read-only; review sharing after unarchive")
                    }
                    "suspended" => t("Reconnect requires confirmation"),
                    _ => t("Sharing state unknown"),
                };
                let queued = self
                    .company_uploads
                    .iter()
                    .filter(|item| item.binding_id == binding.binding_id && item.state == "pending")
                    .count();
                let blocked = self
                    .company_uploads
                    .iter()
                    .filter(|item| item.binding_id == binding.binding_id && item.state == "blocked")
                    .count();
                let withdrawn = self
                    .company_suppressed
                    .iter()
                    .filter(|item| item.project_id == binding.project_id)
                    .count();
                let reshare_project = binding.project_id.clone();
                let reshare_directory = binding.local_directory.clone();
                let manual_project = binding.project_id.clone();
                let manual_directory = binding.local_directory.clone();
                let mut details = vec![
                    div()
                        .text_size(FONT_CAPTION)
                        .text_color(theme.muted_foreground)
                        .child(tilde_path(&binding.local_directory))
                        .into_any_element(),
                    div()
                        .text_size(FONT_CAPTION)
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "{} · {} pending · {} blocked",
                            state_label, queued, blocked
                        ))
                        .into_any_element(),
                ];
                if withdrawn > 0 {
                    details.push(
                        div()
                            .text_size(FONT_CAPTION)
                            .text_color(theme.danger)
                            .child(format!(
                                "{}: {withdrawn}",
                                t("Withdrawn sessions awaiting review")
                            ))
                            .into_any_element(),
                    );
                }
                if cancel_armed {
                    details.push(div().text_size(FONT_CAPTION).text_color(theme.danger)
                        .child(t("Cancelling stops future uploads. Existing company copies remain until withdrawn separately."))
                        .into_any_element());
                }
                if let Some(receipt) = self
                    .company_uploads
                    .iter()
                    .filter(|item| {
                        item.binding_id == binding.binding_id && item.last_confirmed_at_ms.is_some()
                    })
                    .max_by_key(|item| item.last_confirmed_at_ms)
                {
                    let when = receipt
                        .last_confirmed_at_ms
                        .and_then(chrono::DateTime::from_timestamp_millis)
                        .map(|date| date.to_rfc3339())
                        .unwrap_or_default();
                    let revision = receipt.last_confirmed_revision_id.as_deref().unwrap_or("");
                    details.push(
                        div()
                            .text_size(FONT_CAPTION)
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{}: {when} · {revision}",
                                t("Last confirmed upload")
                            ))
                            .into_any_element(),
                    );
                }
                if let Some(error) = self
                    .company_uploads
                    .iter()
                    .filter(|item| {
                        item.binding_id == binding.binding_id && item.last_error.is_some()
                    })
                    .max_by_key(|item| item.attempts)
                    .and_then(|item| item.last_error.as_deref())
                {
                    details.push(
                        div()
                            .text_size(FONT_CAPTION)
                            .text_color(theme.danger)
                            .child(format!("{}: {error}", t("Upload issue")))
                            .into_any_element(),
                    );
                }
                rows.push(
                    settings_info_card(
                        t("Confirmed sharing binding"),
                        details,
                        h_flex()
                            .gap(SPACE_SM)
                            .when(binding.state == "suspended" && !project_archived, |row| {
                                row.child(
                                    settings_button(
                                        Button::new(("company-reconnect-binding", binding_ix))
                                            .label(t("Review and reconnect"))
                                            .disabled(self.archive_busy),
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.share_target_project =
                                                Some(reconnect_project_id.clone());
                                            this.share_history_mode = "new".into();
                                            this.archive_request(
                                                ArchiveRequest::PreviewShare {
                                                    directory: reconnect_directory.clone(),
                                                },
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .child(
                                settings_button(
                                    Button::new(("company-sync-binding", binding_ix))
                                        .label(t("Sync now"))
                                        .disabled(self.archive_busy || binding.state != "active"),
                                    cx,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.archive_request(ArchiveRequest::CompanySyncNow, cx)
                                    },
                                )),
                            )
                            .when(can_transition, |row| {
                                row.child(
                                    settings_button(
                                        Button::new(("company-cancel-binding", binding_ix))
                                            .label(if cancel_armed {
                                                t("Confirm cancel binding")
                                            } else {
                                                t("Cancel binding")
                                            })
                                            .disabled(self.archive_busy),
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if this.company_cancel_pending.as_deref()
                                                == Some(cancel_binding_id.as_str())
                                            {
                                                this.company_cancel_pending = None;
                                                this.archive_request(
                                                    ArchiveRequest::CompanyBindingState {
                                                        binding_id: cancel_binding_id.clone(),
                                                        target_state: "cancelled".into(),
                                                    },
                                                    cx,
                                                );
                                            } else {
                                                this.company_cancel_pending =
                                                    Some(cancel_binding_id.clone());
                                                cx.notify();
                                            }
                                        },
                                    )),
                                )
                            })
                            .child(
                                settings_button(
                                    Button::new(("company-state-binding", binding_ix))
                                        .label(if binding.state == "active" {
                                            t("Pause sharing")
                                        } else {
                                            t("Resume sharing")
                                        })
                                        .disabled(self.archive_busy || !can_transition),
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.archive_request(
                                            ArchiveRequest::CompanyBindingState {
                                                binding_id: binding_id.clone(),
                                                target_state: target_state.clone(),
                                            },
                                            cx,
                                        )
                                    },
                                )),
                            )
                            .when(withdrawn > 0, |row| {
                                row.child(
                                    settings_button(
                                        Button::new(("company-review-withdrawn", binding_ix))
                                            .label(t("Review withdrawn sessions"))
                                            .disabled(self.archive_busy),
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.share_target_project =
                                                Some(reshare_project.clone());
                                            this.archive_request(
                                                ArchiveRequest::PreviewShare {
                                                    directory: reshare_directory.clone(),
                                                },
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .when(binding.history_mode == "new", |row| {
                                row.child(
                                    settings_button(
                                        Button::new(("company-review-local", binding_ix))
                                            .label(t("Review local sessions"))
                                            .disabled(self.archive_busy),
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.share_target_project =
                                                Some(manual_project.clone());
                                            this.archive_request(
                                                ArchiveRequest::PreviewShare {
                                                    directory: manual_directory.clone(),
                                                },
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .into_any_element(),
                        zpx(88.),
                        cx,
                    )
                    .into_any_element(),
                );
            }
            if let Some(project_id) = &self.company_active_project {
                let search_project = project_id.clone();
                rows.push(
                    section_title(t("Company project library"), cx)
                        .pt(SPACE_MD)
                        .into_any_element(),
                );
                rows.push(
                    h_flex()
                        .gap(SPACE_SM)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.company_search_input)),
                        )
                        .child(
                            settings_button(
                                Button::new("company-search")
                                    .label(t("Search"))
                                    .disabled(self.archive_busy),
                                cx,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let query =
                                        this.company_search_input.read(cx).text().to_string();
                                    this.archive_request(
                                        ArchiveRequest::CompanySearch {
                                            project_id: search_project.clone(),
                                            query,
                                        },
                                        cx,
                                    );
                                },
                            )),
                        )
                        .into_any_element(),
                );
                if let Some(results) = self
                    .company_search_results
                    .as_ref()
                    .and_then(|v| v.as_array())
                {
                    for (ix, hit) in results.iter().enumerate() {
                        let title = hit.get("title").and_then(|v| v.as_str()).unwrap_or("");
                        let snippet = hit.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
                        let id = hit
                            .get("publication_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_owned();
                        rows.push(
                            settings_info_card(
                                title.to_owned(),
                                vec![div()
                                    .text_size(FONT_CAPTION)
                                    .text_color(theme.muted_foreground)
                                    .child(snippet.to_owned())
                                    .into_any_element()],
                                settings_button(
                                    Button::new(("company-search-hit", ix))
                                        .label(t("View"))
                                        .disabled(self.archive_busy),
                                    cx,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.archive_request(
                                        ArchiveRequest::CompanyDetail {
                                            publication_id: id.clone(),
                                        },
                                        cx,
                                    );
                                }))
                                .into_any_element(),
                                zpx(76.),
                                cx,
                            )
                            .into_any_element(),
                        );
                    }
                }
                for (ix, publication) in self.company_publications.iter().enumerate() {
                    let id = publication.id.clone();
                    let export_id = id.clone();
                    let export_project = project_id.clone();
                    let own_publication = publication.publisher_user_id == status.user_id;
                    let withdraw_id = id.clone();
                    rows.push(
                        settings_info_card(
                            publication.title.clone(),
                            vec![div()
                                .text_size(FONT_CAPTION)
                                .text_color(theme.muted_foreground)
                                .child(crate::tf!("Shared by {}", publication.publisher_user_id))
                                .into_any_element()],
                            h_flex()
                                .gap(SPACE_SM)
                                .child(
                                    settings_button(
                                        Button::new(("company-publication-view", ix))
                                            .label(t("View"))
                                            .disabled(self.archive_busy),
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.archive_request(
                                                ArchiveRequest::CompanyDetail {
                                                    publication_id: id.clone(),
                                                },
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    settings_button(
                                        Button::new(("company-publication-export", ix))
                                            .label(t("Export dataset"))
                                            .disabled(self.archive_busy),
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.prompt_company_export(
                                                export_project.clone(),
                                                export_id.clone(),
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .when(own_publication, |row| {
                                    row.child(
                                        settings_button(
                                            Button::new(("company-publication-withdraw", ix))
                                                .label(t("Withdraw sharing"))
                                                .disabled(self.archive_busy),
                                            cx,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.withdraw_pending = Some(withdraw_id.clone());
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                                .into_any_element(),
                            zpx(76.),
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                if let Some(pending_id) = &self.withdraw_pending {
                    let pending_id = pending_id.clone();
                    rows.push(settings_info_card(
                            t("Confirm withdrawal"),
                            vec![div().text_size(FONT_CAPTION).text_color(theme.danger)
                                .child(t("Company readers will immediately lose access. Automatic sharing of this session will stop. A new share requires reviewing the full session again."))
                                .into_any_element()],
                            h_flex().gap(SPACE_SM)
                                .child(settings_button(Button::new("company-withdraw-confirm")
                                    .label(t("Confirm withdrawal"))
                                    .disabled(self.archive_busy),cx)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.archive_request(ArchiveRequest::CompanyWithdraw { publication_id: pending_id.clone() }, cx);
                                    })))
                                .child(settings_button(Button::new("company-withdraw-cancel")
                                    .label(t("Cancel")),cx)
                                    .on_click(cx.listener(|this, _, _, cx| { this.withdraw_pending = None; cx.notify(); })))
                                .into_any_element(),
                            zpx(215.),cx).into_any_element());
                }
                if let Some(detail) = &self.company_detail {
                    rows.push(
                        section_title(t("Company shared conversation"), cx)
                            .pt(SPACE_MD)
                            .into_any_element(),
                    );
                    if let Some(messages) = detail.get("mainline").and_then(|v| v.as_array()) {
                        for (ix, message) in messages.iter().enumerate() {
                            let role = message
                                .get("role")
                                .and_then(|v| v.as_str())
                                .unwrap_or("unknown");
                            rows.push(Self::company_message_card(
                                message,
                                format!("{role} · {}", ix + 1),
                                cx,
                            ));
                        }
                    }
                    if let Some(sidechains) =
                        detail.get("sidechain_messages").and_then(|v| v.as_object())
                    {
                        for (id, messages) in sidechains {
                            let label = detail
                                .get("sidechains")
                                .and_then(|v| v.as_array())
                                .and_then(|items| {
                                    items.iter().find(|item| {
                                        item.get("id").and_then(|v| v.as_str()) == Some(id.as_str())
                                    })
                                })
                                .and_then(|item| item.get("description").and_then(|v| v.as_str()))
                                .unwrap_or(id);
                            rows.push(
                                section_title(format!("{}: {label}", t("Subagent")), cx)
                                    .pt(SPACE_MD)
                                    .into_any_element(),
                            );
                            if let Some(messages) = messages.as_array() {
                                for (ix, message) in messages.iter().enumerate() {
                                    let role = message
                                        .get("role")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("unknown");
                                    rows.push(Self::company_message_card(
                                        message,
                                        format!("{role} · {}", ix + 1),
                                        cx,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        } else {
            rows.push(
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .child(t("Company login alone does not share local sessions."))
                    .into_any_element(),
            );
        }
        for (label, input) in [
            (t("Server URL"), &self.company_url_input),
            (t("Company username"), &self.company_username_input),
            (t("Password"), &self.company_password_input),
            (
                t("New password for first login, if required"),
                &self.company_new_password_input,
            ),
        ] {
            rows.push(
                settings_info_card(
                    label,
                    vec![Input::new(input).into_any_element()],
                    div().into_any_element(),
                    zpx(70.),
                    cx,
                )
                .into_any_element(),
            );
        }
        rows.push(
            settings_primary_button(
                Button::new("company-login")
                    .label(t("Sign in to company"))
                    .disabled(self.archive_busy),
                cx,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                let server_url = this.company_url_input.read(cx).text().to_string();
                let username = this.company_username_input.read(cx).text().to_string();
                let password = this.company_password_input.read(cx).text().to_string();
                let new_password = this.company_new_password_input.read(cx).text().to_string();
                this.company_password_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                this.company_new_password_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                this.archive_request(
                    ArchiveRequest::CompanyLogin {
                        server_url,
                        username,
                        password,
                        new_password: (!new_password.is_empty()).then_some(new_password),
                    },
                    cx,
                );
            }))
            .into_any_element(),
        );
        if let Some(error) = &self.archive_error {
            rows.push(
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.danger)
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        Self::rows_page(
            "settings-company-scroll",
            t("Company"),
            t("Sign in, inspect projects, then confirm a local sharing scope."),
            SPACE_SM,
            rows,
            cx,
        )
    }

    #[cfg(unix)]
    fn render_archive_sources(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let mut rows = vec![section_title(t("Local archive"), cx)
            .pt(SPACE_MD)
            .into_any_element()];
        let data_path = agent_cospace_daemon::ipc::default_data_root()
            .map(|path| tilde_path(&path.to_string_lossy()))
            .unwrap_or_else(|_| t("Storage location unavailable").to_string());
        let status = match &self.archive {
            Some(response) => format!(
                "{} · {}",
                crate::tf!("{} archived sessions", response.archived_sessions),
                data_path
            ),
            None => data_path,
        };
        let control =
            if self
                .archive
                .as_ref()
                .is_some_and(|r| r.configured.is_empty() && !r.detected.is_empty())
            {
                settings_primary_button(
                    Button::new("archive-start")
                        .label(t("Start local collection"))
                        .disabled(self.archive_busy),
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.archive_request(ArchiveRequest::StartDetected, cx)
                }))
                .into_any_element()
            } else {
                settings_button(
                    Button::new("archive-refresh")
                        .label(t("Refresh"))
                        .disabled(self.archive_busy),
                    cx,
                )
                .on_click(
                    cx.listener(|this, _, _, cx| this.archive_request(ArchiveRequest::Sources, cx)),
                )
                .into_any_element()
            };
        rows.push(
            settings_info_card(
                t("Agent CoSpace archive"),
                vec![div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .child(status)
                    .into_any_element(),
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .child(t("Collection stays on this computer. Company sharing needs separate confirmation."))
                    .into_any_element()],
                control,
                zpx(96.),
                cx,
            )
            .into_any_element(),
        );
        let requested = self.archive_new_data_root_input.read(cx).text().to_string();
        let confirming = self.archive_relocate_pending.as_deref() == Some(requested.trim());
        rows.push(settings_info_card(
            t("Archive data location"),
            vec![
                Input::new(&self.archive_new_data_root_input).into_any_element(),
                div().text_size(FONT_CAPTION).text_color(theme.muted_foreground)
                    .child(t("Moving pauses local collection and company uploads. The old archive stays on disk; the new location becomes authoritative only after verification."))
                    .into_any_element(),
            ],
            settings_button(
                Button::new("archive-relocate-data")
                    .label(if confirming { t("Confirm move") } else { t("Move archive") })
                    .disabled(self.archive_busy), cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    let path = this.archive_new_data_root_input.read(cx).text().to_string();
                    this.relocate_archive_data(path, cx);
                })).into_any_element(),
            zpx(140.), cx,
        ).into_any_element());
        if let Some(error) = &self.archive_error {
            rows.push(
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.danger)
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        if let Some(response) = &self.archive {
            let mut sources: Vec<_> = response
                .detected
                .iter()
                .map(|source| {
                    let enabled = response
                        .configured
                        .iter()
                        .find(|entry| entry.agent == source.agent && entry.root == source.root)
                        .is_some_and(|entry| entry.enabled);
                    (
                        source.agent.clone(),
                        source.root.clone(),
                        if source.agent == "opencode" {
                            t("Session rows from SQLite; no credentials or unrelated sessions")
                                .to_string()
                        } else {
                            t("Native session transcripts and referenced sidechains").to_string()
                        },
                        enabled,
                        true,
                    )
                })
                .collect();
            for entry in &response.configured {
                if !sources
                    .iter()
                    .any(|row| row.0 == entry.agent && row.1 == entry.root)
                {
                    sources.push((
                        entry.agent.clone(),
                        entry.root.clone(),
                        t("Source not currently available").to_string(),
                        entry.enabled,
                        false,
                    ));
                }
            }
            if sources.is_empty() {
                rows.push(
                    div()
                        .text_size(FONT_CAPTION)
                        .text_color(theme.muted_foreground)
                        .child(t("No supported session source detected."))
                        .into_any_element(),
                );
            }
            for (ix, (agent, root, content, enabled, available)) in sources.into_iter().enumerate()
            {
                let name = AgentId::from_str(&agent)
                    .map(|id| id.display_name().to_string())
                    .unwrap_or_else(|| agent.clone());
                let action = if enabled {
                    ArchiveRequest::Disable {
                        agent: agent.clone(),
                        root: root.clone(),
                    }
                } else {
                    ArchiveRequest::Enable {
                        agent: agent.clone(),
                        root: root.clone(),
                    }
                };
                let button = settings_button(
                    Button::new(("archive-source", ix))
                        .label(if enabled { t("Pause") } else { t("Enable") })
                        .disabled(self.archive_busy || (!enabled && !available)),
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.archive_request(action.clone(), cx);
                }));
                rows.push(
                    settings_info_card(
                        name,
                        vec![
                            div()
                                .text_size(FONT_CAPTION)
                                .text_color(theme.muted_foreground)
                                .child(tilde_path(&root))
                                .into_any_element(),
                            div()
                                .text_size(FONT_CAPTION)
                                .text_color(theme.muted_foreground)
                                .child(content)
                                .into_any_element(),
                        ],
                        button.into_any_element(),
                        zpx(88.),
                        cx,
                    )
                    .into_any_element(),
                );
                for issue in response
                    .issues
                    .iter()
                    .filter(|issue| issue.agent == agent && issue.root == root)
                    .take(3)
                {
                    let label = match issue.code.as_str() {
                        "missing_permission" => t("Missing permission"),
                        "source_unavailable" => t("Source unavailable"),
                        "source_truncated" => t("Source truncated"),
                        "parse_error" => t("Parse failed"),
                        _ => t("Collection failed"),
                    };
                    rows.push(
                        div()
                            .text_size(FONT_CAPTION)
                            .text_color(theme.danger)
                            .child(format!("{label}: {}", issue.detail))
                            .into_any_element(),
                    );
                }
            }
        }
        rows.push(
            section_title(t("Add session source"), cx)
                .pt(SPACE_MD)
                .into_any_element(),
        );
        rows.push(
            h_flex()
                .gap(SPACE_SM)
                .children(
                    [
                        ("codex", "Codex"),
                        ("claude-code", "Claude Code"),
                        ("opencode", "OpenCode"),
                        ("workbuddy", "WorkBuddy"),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(index, (agent, label))| {
                        let selected = self.archive_custom_agent == agent;
                        settings_button(
                            Button::new(("archive-custom-agent", index))
                                .label(label)
                                .selected(selected),
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.archive_custom_agent = agent.into();
                            cx.notify();
                        }))
                        .into_any_element()
                    }),
                )
                .into_any_element(),
        );
        rows.push(
            settings_info_card(
                t("Native session source path"),
                vec![Input::new(&self.archive_custom_root_input).into_any_element()],
                settings_button(
                    Button::new("archive-add-custom-source")
                        .label(t("Add source"))
                        .disabled(self.archive_busy),
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let root = this.archive_custom_root_input.read(cx).text().to_string();
                    this.archive_request(
                        ArchiveRequest::Enable {
                            agent: this.archive_custom_agent.clone(),
                            root,
                        },
                        cx,
                    );
                }))
                .into_any_element(),
                zpx(88.),
                cx,
            )
            .into_any_element(),
        );
        rows
    }

    #[cfg(unix)]
    fn render_local_archive_sessions(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let mut rows = vec![section_title(t("Local archive sessions"), cx)
            .pt(SPACE_MD)
            .into_any_element()];
        let Some(response) = &self.archive else {
            return rows;
        };
        if response.local_sessions.is_empty() && response.local_session_states.is_empty() {
            rows.push(
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .child(t("No local archive sessions"))
                    .into_any_element(),
            );
            return rows;
        }
        for (ix, session) in response.local_sessions.iter().enumerate() {
            let hidden = response
                .local_session_states
                .iter()
                .any(|state| state.source_key == session.source_key && state.state == "hidden");
            let key_for_visibility = session.source_key.clone();
            let key_for_delete = session.source_key.clone();
            let awaiting_delete = self.local_delete_pending.as_deref() == Some(&session.source_key);
            let visibility = settings_button(
                Button::new(("local-archive-visibility", ix))
                    .label(if hidden {
                        t("Unhide local archive")
                    } else {
                        t("Hide from local list")
                    })
                    .disabled(self.archive_busy),
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.local_delete_pending = None;
                this.archive_request(
                    if hidden {
                        ArchiveRequest::LocalUnhide {
                            source_key: key_for_visibility.clone(),
                        }
                    } else {
                        ArchiveRequest::LocalHide {
                            source_key: key_for_visibility.clone(),
                        }
                    },
                    cx,
                );
            }));
            let deletion = settings_button(
                Button::new(("local-archive-delete", ix))
                    .label(if awaiting_delete {
                        t("Confirm local archive deletion")
                    } else {
                        t("Delete local archive")
                    })
                    .disabled(self.archive_busy),
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.local_delete_pending.as_deref() == Some(&key_for_delete) {
                    this.archive_request(
                        ArchiveRequest::LocalDelete {
                            source_key: key_for_delete.clone(),
                        },
                        cx,
                    );
                } else {
                    this.local_delete_pending = Some(key_for_delete.clone());
                    cx.notify();
                }
            }));
            let mut details = vec![
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} · {}",
                        session.metadata.agent,
                        tilde_path(&session.metadata.source_locator)
                    ))
                    .into_any_element(),
                div()
                    .text_size(FONT_CAPTION)
                    .text_color(theme.muted_foreground)
                    .child(if hidden {
                        t("Hidden locally; collection and company sharing continue.")
                    } else {
                        t("Local archive remains independent of source logs and company copies.")
                    })
                    .into_any_element(),
            ];
            if awaiting_delete {
                details.push(div().text_size(FONT_CAPTION).text_color(theme.danger)
                    .child(t("Deletion keeps original tool logs and company copies, but stops collection and pending uploads for this session. Recollect explicitly to import again."))
                    .into_any_element());
            }
            rows.push(
                settings_info_card(
                    session.metadata.title.clone(),
                    details,
                    h_flex()
                        .gap(SPACE_SM)
                        .child(visibility)
                        .child(deletion)
                        .into_any_element(),
                    zpx(110.),
                    cx,
                )
                .into_any_element(),
            );
        }
        for (ix, state) in response
            .local_session_states
            .iter()
            .filter(|state| state.state == "deleted")
            .enumerate()
        {
            let source_key = state.source_key.clone();
            rows.push(settings_info_card(
                state.title.clone(),
                vec![div().text_size(FONT_CAPTION).text_color(theme.muted_foreground)
                    .child(format!("{} · {}", state.agent, tilde_path(&state.source_locator)))
                    .into_any_element(),
                    div().text_size(FONT_CAPTION).text_color(theme.muted_foreground)
                    .child(t("Local archive deleted; original tool logs and company copies remain."))
                    .into_any_element()],
                settings_button(Button::new(("local-archive-recollect", ix))
                    .label(t("Recollect local archive")).disabled(self.archive_busy), cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.archive_request(ArchiveRequest::LocalRecollect {
                            source_key: source_key.clone(),
                        }, cx)
                    })).into_any_element(),
                zpx(100.), cx,
            ).into_any_element());
        }
        rows
    }

    fn render_data(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let snapshot = self.workbench.read(cx).data_settings_snapshot();
        // 会话计数的措辞单点在 workbench 的 session_tally(Locations 与
        // Remote hosts 也用它);这里只补分隔符,不再复制一遍句子。占用已含
        // remotes/ 镜像(Workbench 后台算好放进快照),镜像非零时另注一句
        let mut summary = format!(
            "{} · {}",
            crate::workbench::session_tally(snapshot.session_count),
            format_storage_size(snapshot.size_bytes)
        );
        if snapshot.remote_bytes > 0 {
            summary.push(' ');
            summary.push_str(&crate::tf!(
                "({} in remote mirrors)",
                format_storage_size(snapshot.remote_bytes)
            ));
        }
        let summary: SharedString = summary.into();
        let reveal_path = snapshot.raw_path.clone();
        let show_in_finder = settings_button(
            Button::new("settings-show-data")
                .icon(icon("icons/folder.svg").with_size(zpx(13.)))
                .label(show_in_fm()),
            cx,
        )
        .on_click(move |_, _, _| {
            wake_core::services::terminal::open_in_file_manager(reveal_path.as_ref())
        });
        let details = vec![
            div()
                .w_full()
                .truncate()
                .text_size(FONT_CAPTION)
                .text_color(theme.muted_foreground)
                .child(snapshot.display_path)
                .into_any_element(),
            div()
                .text_size(FONT_CAPTION)
                .text_color(theme.muted_foreground)
                .child(summary)
                .into_any_element(),
        ];

        let mut rows = vec![
            section_title(t("Storage"), cx).into_any_element(),
            settings_info_card(
                t("Wake data"),
                details,
                show_in_finder.into_any_element(),
                zpx(84.),
                cx,
            )
            .into_any_element(),
            section_title(t("Hidden sessions"), cx)
                .pt(SPACE_MD)
                .into_any_element(),
            self.render_hidden_sessions(cx),
        ];
        #[cfg(unix)]
        {
            rows.extend(self.render_archive_sources(cx));
            rows.extend(self.render_local_archive_sessions(cx));
            rows.extend(self.render_share_preview(cx));
        }
        Self::rows_page(
            "settings-data-scroll",
            t("Data"),
            t("See where Wake stores local data. Sessions refresh automatically."),
            SPACE_SM,
            rows,
            cx,
        )
    }

    /// Data 页的"已隐藏的会话":Wake 不再列出、来源却还在的会话(删除存在别家自己数据里的
    /// 会话其实是隐藏),一次隐藏一行——随它一起藏的子会话算在里面——右端取消隐藏。要把各家的
    /// 会话列一遍才对得出,进页时 Workbench 在后台对(`refresh_hidden_sessions`)
    fn render_hidden_sessions(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let hidden = self.workbench.read(cx).hidden_sessions();
        let note = |text: SharedString, color: Hsla| {
            h_flex()
                .min_h(zpx(48.))
                .px(SPACE_LG)
                .items_center()
                .text_size(FONT_CAPTION)
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(error) = &hidden.error {
            rows.push(note(error.clone(), theme.danger));
        }
        if hidden.groups.is_empty() {
            if hidden.checking {
                rows.push(note(t("Checking…").into(), theme.muted_foreground));
            } else if hidden.error.is_none() {
                rows.push(note(t("No hidden sessions").into(), theme.muted_foreground));
            }
        }
        rows.extend(
            hidden
                .groups
                .iter()
                .enumerate()
                .map(|(ix, group)| self.render_hidden_row(ix, group, hidden.unhiding, cx)),
        );
        hairline_card(rows, cx).into_any_element()
    }

    /// 已隐藏的一行:品牌图 + 用户点的那条会话的标题,副行项目 · 一起藏的子会话数 · 哪天藏的
    fn render_hidden_row(
        &self,
        ix: usize,
        group: &wake_core::cleanup::HiddenGroup,
        unhiding: Option<i64>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let head = &group.head;
        let mut caption = vec![if head.project_name.is_empty() {
            t("Unknown project").to_string()
        } else {
            head.project_name.clone()
        }];
        if group.nested > 0 {
            caption.push(crate::workbench::nested_tally(group.nested as i64));
        }
        caption.push(crate::tf!(
            "Hidden {}",
            crate::format::short_date(group.hidden_at)
        ));
        let workbench = self.workbench.clone();
        let hidden_at = group.hidden_at;
        h_flex()
            .id(("settings-hidden-row", ix))
            .min_h(zpx(60.))
            .w_full()
            .px(SPACE_LG)
            .gap(SPACE_MD)
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(ICON_TEXT_GAP)
                    .items_center()
                    .child(
                        img(head.agent.brand_icon(theme.mode.is_dark()))
                            .size(zpx(17.))
                            .flex_shrink_0(),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(zpx(3.))
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_size(FONT_BODY)
                                    .text_color(theme.foreground)
                                    .child(head.title.clone()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_size(FONT_CAPTION)
                                    .text_color(theme.muted_foreground)
                                    .child(caption.join(" · ")),
                            ),
                    ),
            )
            .child(
                settings_button(
                    Button::new(("settings-unhide", ix))
                        .label(t("Unhide"))
                        .loading(unhiding == Some(hidden_at))
                        .disabled(unhiding.is_some()),
                    cx,
                )
                .on_click(move |_, _, cx| {
                    workbench.update(cx, |this, cx| this.unhide_sessions(hidden_at, cx));
                }),
            )
            .into_any_element()
    }

    /// Settings → Connect 的复制钮:只有图标,说明在 tooltip——卡上已经摆着要复制的东西或
    /// 一句用法,按钮再写一遍 "Copy path" / "Copy command" 是重复(用户 2026-10-09 定,整页
    /// 统一)。写剪贴板后图标原地变对勾、tooltip 说 Copied,1.6s 复原
    fn copy_button(
        &self,
        id: SharedString,
        tooltip: &'static str,
        text: String,
        cx: &Context<Self>,
    ) -> Button {
        self.copy_button_with("icons/copy.svg", id, tooltip, text, cx)
    }

    /// 同一张卡上的第二个复制钮换个字形:wake-cli 卡的路径与"放进 PATH"的命令并排,
    /// 两个一样的图标分不清
    fn copy_button_with(
        &self,
        glyph: &'static str,
        id: SharedString,
        tooltip: &'static str,
        text: String,
        cx: &Context<Self>,
    ) -> Button {
        let copied = self.copied.as_ref() == Some(&id);
        let clicked_id = id.clone();
        let button = Button::new(id)
            .icon(icon(if copied { "icons/check.svg" } else { glyph }).with_size(zpx(13.)))
            .tooltip(if copied { t("Copied") } else { tooltip });
        settings_button(button, cx).on_click(cx.listener(move |this, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            this.show_copied(clicked_id.clone(), cx);
        }))
    }

    fn show_copied(&mut self, id: SharedString, cx: &mut Context<Self>) {
        self.copied_generation = self.copied_generation.wrapping_add(1);
        let generation = self.copied_generation;
        self.copied = Some(id);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1_600))
                .await;
            this.update(cx, |this, cx| {
                if this.copied_generation == generation {
                    this.copied = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Settings → Connect:把 Wake 的索引只读接给 coding agent。页面只放**状态与动作**:
    /// 每块一张卡(二进制路径、一句用法或每家一行)+ 只有图标的复制钮,区块标题右端挂
    /// Setup guide。代码块与工具表都不放——那是 README 的内容,塞进设置窗怎么排都像教程
    /// (用户 2026-09-08 三轮定稿)。只展示与复制,不代写别家配置;片段与 `wake-mcp setup` /
    /// `wake-cli setup` 同源(wake-core 的 mcp / cli)
    fn render_connect(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let dark = theme.mode.is_dark();
        let info = &self.connect;
        let mono = theme.mono_font_family.clone();
        let count = info.snippets.len();

        let agent_rows: Vec<AnyElement> = info
            .snippets
            .iter()
            .enumerate()
            .map(|(ix, s)| {
                let shown = self.connect_shown.contains(&ix);
                let copy = self.copy_button(
                    format!("connect-copy-{ix}").into(),
                    t(s.copy_label),
                    s.text.clone(),
                    cx,
                );
                // 低强调的展开切换:片段默认收起,想核对再看
                let toggle = Button::new(SharedString::from(format!("connect-show-{ix}")))
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .color(theme.transparent)
                            .foreground(theme.muted_foreground)
                            .hover(theme.secondary_hover)
                            .active(theme.popover),
                    )
                    .small()
                    .rounded(RADIUS_BUTTON)
                    .icon(
                        icon(if shown {
                            "icons/chevron-down.svg"
                        } else {
                            "icons/chevron-right.svg"
                        })
                        .with_size(zpx(13.)),
                    )
                    .label(if shown { t("Hide") } else { t("Show") })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.connect_shown.remove(&ix) {
                            this.connect_shown.insert(ix);
                        }
                        cx.notify();
                    }));
                v_flex()
                    .w_full()
                    .when(ix + 1 < count, |this| {
                        this.border_b_1().border_color(theme.border)
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .min_h(zpx(52.))
                            .px(SPACE_LG)
                            .py(SPACE_SM)
                            .gap(ICON_TEXT_GAP)
                            .items_center()
                            .child(img(s.agent.brand_icon(dark)).size(zpx(17.)).flex_shrink_0())
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(zpx(2.))
                                    .child(
                                        div()
                                            .text_size(FONT_BODY)
                                            .text_color(theme.foreground)
                                            .child(s.client),
                                    )
                                    .child(
                                        div()
                                            .text_size(FONT_CAPTION)
                                            .text_color(theme.muted_foreground)
                                            .child(t(s.hint)),
                                    ),
                            )
                            .child(toggle)
                            .child(copy),
                    )
                    .when(shown, |this| {
                        // 默认收起,所以行元素只在展开时才建
                        let lines = s
                            .text
                            .lines()
                            .map(|l| div().child(l.to_string()).into_any_element());
                        this.child(
                            // 左缘对齐到文字轴:行内边距 + 图标 17 + 间距 12
                            v_flex()
                                .ml(SPACE_LG + zpx(17.) + SPACE_MD)
                                .mr(SPACE_LG)
                                .mb(SPACE_MD)
                                .px(SPACE_MD)
                                .py(SPACE_SM)
                                .rounded(theme.radius)
                                .bg(theme.secondary)
                                .font_family(mono.clone())
                                .text_size(FONT_CAPTION)
                                .text_color(theme.foreground)
                                .children(lines),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        // 信息卡里那条 mono 副信息;exists=false 再补一句红字
        let mono_details = |display: SharedString, exists: bool| {
            let mut out = vec![div()
                .w_full()
                .truncate()
                .text_size(FONT_CAPTION)
                .font_family(mono.clone())
                .text_color(theme.muted_foreground)
                .child(display)
                .into_any_element()];
            if !exists {
                out.push(
                    div()
                        .text_size(FONT_CAPTION)
                        .text_color(theme.danger)
                        .child(t("Not found next to the Wake app — reinstall Wake"))
                        .into_any_element(),
                );
            }
            out
        };
        // wake-mcp 与 wake-cli 的卡完全同构,只差名字、路径与按钮 id
        let binary_card = |primary: &'static str,
                           id: &'static str,
                           f: &BinaryFacts,
                           extra: Option<AnyElement>| {
            settings_info_card(
                primary,
                mono_details(f.display.clone(), f.exists),
                // 复制路径的钮恒在最右,两张卡的同一个动作才对得齐;附加动作放它左边
                h_flex()
                    .flex_shrink_0()
                    .gap(SPACE_SM)
                    .items_center()
                    .children(extra)
                    .child(self.copy_button(id.into(), t("Copy path"), f.path.clone(), cx))
                    .into_any_element(),
                zpx(84.),
                cx,
            )
            .into_any_element()
        };
        let copy_cli_command = info.cli_path_command.clone().map(|cmd| {
            self.copy_button_with(
                "icons/terminal.svg",
                "connect-copy-cli-command".into(),
                t("Copy the command that adds wake-cli to PATH"),
                cmd,
                cx,
            )
            .into_any_element()
        });
        let skill_card = settings_info_card(
            t("Wake skill"),
            mono_details(wake_core::cli::SKILL_INSTALL.into(), true),
            self.copy_button(
                "connect-copy-skill".into(),
                t("Copy command"),
                wake_core::cli::SKILL_INSTALL.to_string(),
                cx,
            )
            .into_any_element(),
            zpx(84.),
            cx,
        );
        // 一行卡:区块标题已经点了名,卡里只放一句怎么用 + 复制钮(用户 2026-10-09:名字行
        // 多余、两行没必要、一张等宽一张正文挨着太杂;命令在复制钮里,不必摆出来)
        let one_line_card = |s: &wake_core::mcp::SetupSnippet, id: &'static str| {
            settings_info_card(
                t(s.hint),
                Vec::new(),
                self.copy_button(id.into(), t(s.copy_label), s.text.clone(), cx)
                    .into_any_element(),
                zpx(48.),
                cx,
            )
            .into_any_element()
        };

        // 区块标题右侧的文档链接:MCP 面与命令行面各链自己那份,页尾只放一条
        // 会让读 CLI 那半页的人点进 MCP 的参考里。设置窗里不放文档,所以这页
        // 只有状态、动作与这几个去处,没有解释性的散文(用户 2026-09-11 定)
        let titled = |label: &'static str, guide: Option<(&'static str, &'static str)>| {
            h_flex()
                .flex_shrink_0()
                .gap(SPACE_SM)
                .items_center()
                .child(section_title(label, cx).flex_1())
                .children(guide.map(|(id, url)| {
                    div()
                        .id(id)
                        .cursor_pointer()
                        .flex_shrink_0()
                        .text_size(FONT_CAPTION)
                        .text_color(theme.primary)
                        .on_click(move |_, _, cx| cx.open_url(url))
                        .child(t("Setup guide"))
                }))
        };

        // 区块同一种写法:(标题, 文档链接, 卡),有没有链接、有没有这块都写在数据里,
        // 间距一律"不是第一块就加",不靠各块自己记。链接的规则一句话:**每个面的第一个
        // 区块挂自己的文档**——Claude Code plugin、Codex plugin 各是一面,MCP 面 = MCP server
        // + MCP clients,命令行面 = Command line + Skill。两家的插件放最前:一条命令就把 MCP
        // 与开场交接一起装好,是最省事的那条路。标题用各家的正名(用户 2026-10-09 定:不自己
        // 起名字;Codex 那块原先是它官方的 hooks 配置,2026-10-10 有了真正的 Codex 插件才改名);
        // 这两块 Windows 上没有(片段给 None)
        let sections = [
            (
                t("Claude Code plugin"),
                Some((
                    "connect-claude-plugin-setup-guide",
                    CONNECT_CLAUDE_PLUGIN_GUIDE_URL,
                )),
                info.claude_plugin
                    .as_ref()
                    .map(|s| one_line_card(s, "connect-copy-claude-plugin")),
            ),
            (
                t("Codex plugin"),
                Some((
                    "connect-codex-plugin-setup-guide",
                    CONNECT_CODEX_PLUGIN_GUIDE_URL,
                )),
                info.codex_plugin
                    .as_ref()
                    .map(|s| one_line_card(s, "connect-copy-codex-plugin")),
            ),
            (
                t("MCP server"),
                Some(("connect-setup-guide", CONNECT_GUIDE_URL)),
                Some(binary_card(
                    "wake-mcp",
                    "connect-copy-path",
                    &info.mcp,
                    None,
                )),
            ),
            (
                t("MCP clients"),
                None,
                Some(
                    v_flex()
                        .w_full()
                        .flex_shrink_0()
                        .overflow_hidden()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .children(agent_rows)
                        .into_any_element(),
                ),
            ),
            (
                t("Command line"),
                Some(("connect-cli-setup-guide", CONNECT_CLI_GUIDE_URL)),
                Some(binary_card(
                    "wake-cli",
                    "connect-copy-cli-path",
                    &info.cli,
                    copy_cli_command,
                )),
            ),
            (t("Skill"), None, Some(skill_card.into_any_element())),
        ];
        let rows = sections
            .into_iter()
            .filter_map(|(title, guide, card)| card.map(|card| (title, guide, card)))
            .enumerate()
            .flat_map(|(ix, (title, guide, card))| {
                [
                    titled(title, guide)
                        .when(ix > 0, |this| this.pt(SPACE_LG))
                        .into_any_element(),
                    card,
                ]
            });
        Self::rows_page(
            "settings-connect-scroll",
            t("Connect"),
            t("Let your coding agents look up your past sessions from Wake."),
            SPACE_SM,
            rows,
            cx,
        )
    }

    fn about_link(
        &self,
        id: &'static str,
        label: &'static str,
        url: &'static str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        div()
            .id(id)
            .cursor_pointer()
            .text_size(FONT_LABEL)
            .font_family(theme.mono_font_family.clone())
            .text_color(theme.foreground)
            .hover(|style| style.text_decoration_1())
            .on_click(move |_, _, cx| cx.open_url(url))
            .child(label)
            .into_any_element()
    }

    /// 与 Kooky / Birth 的 About 面板使用同一信息层级，但落在 Wake 已有的
    /// Settings 场景内：产品图标、名称、版本、tagline、仓库和作者署名。
    fn render_about(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let faint = theme.muted_foreground.opacity(0.72);
        let version: SharedString = crate::tf!("Version {}", env!("CARGO_PKG_VERSION")).into();

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .bg(theme.background)
            .child(
                v_flex()
                    .w(zpx(360.))
                    .items_center()
                    .pt(zpx(52.))
                    .child(
                        img("brands/wake.svg")
                            .size(zpx(78.))
                            .flex_shrink_0()
                            .mb(SPACE_MD),
                    )
                    .child(
                        div()
                            .text_size(FONT_DISPLAY)
                            .font_medium()
                            .text_color(theme.foreground)
                            .child("Wake"),
                    )
                    .child(
                        div()
                            .mt(SPACE_XS)
                            .text_size(FONT_LABEL)
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child(version),
                    )
                    .child(
                        div()
                            .mt(SPACE_MD)
                            .text_size(FONT_CAPTION)
                            .text_color(theme.muted_foreground)
                            .child(t("All your AI agent sessions, in one place.")),
                    )
                    .child(div().mt(zpx(14.)).child(self.about_link(
                        "about-github",
                        "GitHub ↗",
                        "https://github.com/iAmCorey/Wake",
                        cx,
                    )))
                    .child(div().w(zpx(32.)).h(px(1.)).my(SPACE_LG).bg(theme.border))
                    .child(
                        div()
                            .text_size(FONT_LABEL)
                            .font_family(theme.mono_font_family.clone())
                            .text_color(faint)
                            .child(t("© 2026 Corey Chiu · MIT License")),
                    )
                    .child(
                        h_flex()
                            .mt(SPACE_XS)
                            .text_size(FONT_LABEL)
                            .font_family(theme.mono_font_family.clone())
                            .text_color(faint)
                            .child(t("Built with ❤️ by "))
                            .child(self.about_link(
                                "about-author",
                                "Corey Chiu",
                                "https://coreychiu.com?utm_source=wake",
                                cx,
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_updates(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let status = self.workbench.read(cx).update_status().clone();
        let checking = matches!(status, UpdateStatus::Checking);
        let update_available = matches!(status, UpdateStatus::Available { .. });
        let status_message: SharedString = match &status {
            UpdateStatus::Idle => t("Check GitHub Releases for a newer version.").into(),
            UpdateStatus::Checking => t("Checking GitHub Releases…").into(),
            UpdateStatus::UpToDate { latest } => {
                crate::tf!("No newer release is available (latest: {}).", latest).into()
            }
            UpdateStatus::Available { latest } => crate::tf!(
                "Wake {} is available. Open the release page to download it.",
                latest
            )
            .into(),
            UpdateStatus::Failed => {
                t("Couldn't check for updates. Check your connection and try again.").into()
            }
        };
        let button_label = match status {
            UpdateStatus::Idle => t("Check for Updates"),
            UpdateStatus::Checking => t("Checking…"),
            UpdateStatus::UpToDate { .. } => t("Check Again"),
            UpdateStatus::Available { .. } => t("View Update"),
            UpdateStatus::Failed => t("Try Again"),
        };
        let button = Button::new("settings-check-updates")
            .icon(icon(if update_available {
                "icons/download.svg"
            } else {
                "icons/refresh-cw.svg"
            }))
            .label(button_label)
            .disabled(checking);
        let mut action = if update_available {
            settings_primary_button(button, cx)
        } else {
            settings_button(button, cx)
        };
        if update_available {
            action = action.on_click(|_, _, cx| cx.open_url(update::LATEST_RELEASE_PAGE));
        } else {
            let workbench = self.workbench.clone();
            action = action.on_click(move |_, _, cx| {
                workbench.update(cx, |this, cx| this.check_for_updates(cx));
            });
        }

        let card = settings_info_card(
            concat!("Wake ", env!("CARGO_PKG_VERSION")),
            vec![div()
                .text_size(FONT_CAPTION)
                .text_color(if matches!(status, UpdateStatus::Failed) {
                    theme.danger
                } else {
                    theme.muted_foreground
                })
                .child(status_message)
                .into_any_element()],
            action.into_any_element(),
            zpx(84.),
            cx,
        );
        Self::rows_page(
            "settings-updates-scroll",
            t("Updates"),
            t("Keep Wake up to date."),
            SPACE_MD,
            [card.into_any_element()],
            cx,
        )
    }

    /// 两页 location 面板的快照重读(见字段注释):只刷当前显示的那页——切页走 Workbench
    /// 的 select_settings_page、本身就 notify,目标页在那一次刷到;设置窗开着时主窗的每次
    /// notify(敲一个搜索字)都会到这里,两页都刷是白付两遍 SQL + stat
    fn refresh_snapshots(&mut self, workbench: &Workbench) {
        #[cfg(unix)]
        if workbench.settings_page() != SettingsPage::Company {
            self.company_projects.clear();
            self.company_active_project = None;
            self.company_publications.clear();
            self.company_detail = None;
            self.company_detail_id = None;
            self.company_search_results = None;
        }
        match workbench.settings_page() {
            SettingsPage::Locations => self.locations = workbench.location_settings_snapshot(),
            SettingsPage::MemoryLocations => {
                self.memory_locations = workbench.memory_location_settings_snapshot()
            }
            _ => {}
        }
    }

    /// Session locations 的一行:Edit… 恒有,Show in Finder 挂存在的路径,Remove 只给自定义行
    fn render_location_row(&self, row: DataSourceRow, ix: usize, cx: &Context<Self>) -> AnyElement {
        let workbench = self.workbench.clone();
        let edit: RowAction = {
            let workbench = workbench.clone();
            let row = row.clone();
            Rc::new(move |window, cx| {
                let row = row.clone();
                workbench.update(cx, |this, cx| this.open_edit_location_form(row, window, cx));
            })
        };
        let reveal = row.exists.then(|| row.raw.clone());
        let remove: Option<RowAction> = row.custom.clone().map(|stored| {
            let workbench = workbench.clone();
            let agent = row.agent;
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let stored = stored.clone();
                workbench.update(cx, |this, cx| {
                    this.delete_location(agent, stored, window, cx)
                });
            }) as RowAction
        });
        let toggle = {
            let (agent, path) = (row.agent, row.raw.clone());
            move |enabled: &bool, window: &mut Window, cx: &mut App| {
                let path = path.clone();
                workbench.update(cx, |this, cx| {
                    this.set_location_enabled(agent, path, *enabled, window, cx)
                });
            }
        };
        self.location_row(
            ix,
            row.display,
            row.tally,
            row.enabled,
            row.exists,
            row_menu(ix, Some(edit), reveal, remove),
            toggle,
            cx,
        )
    }

    /// Memory locations 的一行:默认来源只有开关与 Show in Finder,自定义来源多 Edit /
    /// Remove;项目模式行(`<project>/CLAUDE.md`)没有 Finder
    fn render_memory_location_row(
        &self,
        row: MemoryLocationRow,
        ix: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let workbench = self.workbench.clone();
        let edit: Option<RowAction> = row.custom.then(|| {
            let workbench = workbench.clone();
            let row = row.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let row = row.clone();
                workbench.update(cx, |this, cx| {
                    this.open_edit_memory_location_form(row, window, cx)
                });
            }) as RowAction
        });
        let reveal = row.reveal();
        let remove: Option<RowAction> = row.custom.then(|| {
            let workbench = workbench.clone();
            let (agent, stored) = (row.agent, row.raw.clone());
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let stored = stored.clone();
                workbench.update(cx, |this, cx| {
                    this.delete_memory_source(agent, stored, window, cx)
                });
            }) as RowAction
        });
        let toggle = {
            let (agent, id) = (row.agent, row.raw.clone());
            move |enabled: &bool, window: &mut Window, cx: &mut App| {
                let id = id.clone();
                workbench.update(cx, |this, cx| {
                    this.set_memory_source_enabled(agent, id, *enabled, window, cx)
                });
            }
        };
        self.location_row(
            ix,
            row.display,
            row.tally,
            row.enabled,
            row.exists,
            row_menu(ix, edit, reveal, remove),
            toggle,
            cx,
        )
    }

    /// location 行的壳(Session locations 与 Memory locations 共用):路径 + 计数 / 状态词、
    /// `…` 菜单、开关;停用的行文字降为 muted,路径不在时状态词用 warning 色。两页从不
    /// 同时渲染,元素 id 共用一套
    #[allow(clippy::too_many_arguments)]
    fn location_row(
        &self,
        ix: usize,
        display: SharedString,
        tally: SharedString,
        enabled: bool,
        exists: bool,
        menu: impl IntoElement,
        on_toggle: impl Fn(&bool, &mut Window, &mut App) + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .id(("settings-location-row", ix))
            .min_h(zpx(60.))
            .w_full()
            .px(SPACE_LG)
            .gap(SPACE_MD)
            .items_center()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(zpx(3.))
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(FONT_BODY)
                            .text_color(if enabled {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(display),
                    )
                    .child(
                        div()
                            .text_size(FONT_CAPTION)
                            .text_color(if !enabled || exists {
                                theme.muted_foreground
                            } else {
                                theme.warning
                            })
                            .child(tally),
                    ),
            )
            .child(menu)
            .child(
                Switch::new(("settings-location-enabled", ix))
                    .checked(enabled)
                    .small()
                    .tooltip(if enabled {
                        t("Disable location")
                    } else {
                        t("Enable location")
                    })
                    .on_click(on_toggle),
            )
            .into_any_element()
    }

    /// 一家的一组行(Session locations 与 Memory locations 共用):品牌图 + 名字的组头,
    /// 下面一张圆角卡,行与行之间一条 hairline
    fn render_agent_group(
        &self,
        agent: AgentId,
        rows: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let dark = theme.mode.is_dark();
        v_flex()
            .gap(SPACE_SM)
            .child(
                h_flex()
                    .h(zpx(24.))
                    .gap(ICON_TEXT_GAP)
                    .items_center()
                    .child(img(agent.brand_icon(dark)).size(zpx(17.)).flex_shrink_0())
                    .child(
                        div()
                            .text_size(FONT_CAPTION)
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child(agent.display_name()),
                    ),
            )
            .child(hairline_card(rows, cx))
            .into_any_element()
    }

    /// Settings → Memory locations:Session locations 同形制的页(页壳 `locations_page`)
    fn render_memory_locations(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = self.memory_locations.clone();
        let mut row_offset = 0usize;
        let list = self.render_agent_groups(
            group_by_agent(snapshot.rows, |row| row.agent),
            &mut row_offset,
            Self::render_memory_location_row,
            cx,
        );
        self.locations_page(
            t("Memory locations"),
            t("Choose which memory and instruction files Wake indexes."),
            snapshot.diverged,
            Workbench::open_add_memory_location_form,
            Workbench::restore_default_memory_locations,
            list,
            cx,
        )
    }

    fn render_locations(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let snapshot = self.locations.clone();
        let (available, unavailable): (Vec<_>, Vec<_>) =
            group_by_agent(snapshot.rows, |row| row.agent)
                .into_iter()
                .partition(|(_, rows)| rows.iter().any(|row| row.exists || row.custom.is_some()));
        let unavailable_count = unavailable.len();
        let mut row_offset = 0usize;
        let mut list =
            self.render_agent_groups(available, &mut row_offset, Self::render_location_row, cx);
        if unavailable_count > 0 {
            let unavailable_elements = if self.show_unavailable {
                self.render_agent_groups(
                    unavailable,
                    &mut row_offset,
                    Self::render_location_row,
                    cx,
                )
            } else {
                Vec::new()
            };
            list.push(
                v_flex()
                    .gap(SPACE_LG)
                    .child(
                        h_flex()
                            .id("settings-unavailable-locations")
                            .h(zpx(36.))
                            .w_full()
                            .pr(SPACE_SM)
                            .gap(SPACE_SM)
                            .items_center()
                            .rounded(theme.radius)
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|style| style.bg(theme.secondary_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_unavailable = !this.show_unavailable;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w(zpx(17.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        icon(if self.show_unavailable {
                                            "icons/chevron-down.svg"
                                        } else {
                                            "icons/chevron-right.svg"
                                        })
                                        .with_size(zpx(13.)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(FONT_CAPTION)
                                    .font_medium()
                                    .child(t("Not detected")),
                            )
                            .child(
                                div()
                                    .text_size(FONT_LABEL)
                                    .child(unavailable_count.to_string()),
                            ),
                    )
                    .children(unavailable_elements)
                    .into_any_element(),
            );
        }
        self.locations_page(
            t("Session locations"),
            t("Choose where Wake looks for local agent sessions."),
            snapshot.diverged,
            Workbench::open_add_location_form,
            Workbench::restore_default_locations,
            list,
            cx,
        )
    }

    /// 按 agent 成组渲染(两页共用):行号在整页内连续,各组的元素 id 不重叠
    fn render_agent_groups<R>(
        &self,
        groups: Vec<(AgentId, Vec<R>)>,
        row_offset: &mut usize,
        render_row: impl Fn(&Self, R, usize, &Context<Self>) -> AnyElement,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        groups
            .into_iter()
            .map(|(agent, rows)| {
                let start = *row_offset;
                *row_offset += rows.len();
                let rendered = rows
                    .into_iter()
                    .enumerate()
                    .map(|(ix, row)| render_row(self, row, start + ix, cx))
                    .collect();
                self.render_agent_group(agent, rendered, cx)
            })
            .collect()
    }

    /// location 页的壳(Session locations 与 Memory locations 共用):页头 = 标题 + 一句
    /// 说明 + Add location + `…` 里的 Restore defaults(没有偏离时禁用),下面是可滚动的
    /// 分组列表。两页从不同时渲染,元素 id 共用一套
    #[allow(clippy::too_many_arguments)]
    fn locations_page(
        &self,
        title: &'static str,
        caption: &'static str,
        diverged: bool,
        on_add: fn(&mut Workbench, &mut Window, &mut Context<Workbench>),
        on_restore: fn(&mut Workbench, &mut Window, &mut Context<Workbench>),
        list: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let add_workbench = self.workbench.clone();
        let restore_workbench = self.workbench.clone();
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme.background)
            .child(
                h_flex()
                    .flex_shrink_0()
                    .px(SPACE_XXL)
                    .pt(SETTINGS_PAGE_TOP)
                    .pb(SPACE_XL)
                    .gap(SPACE_LG)
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(zpx(5.))
                            .child(
                                div()
                                    .text_size(FONT_TITLE)
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(FONT_CAPTION)
                                    .text_color(theme.muted_foreground)
                                    .child(caption),
                            ),
                    )
                    .child(
                        settings_button(
                            Button::new("settings-add-location")
                                .icon(icon("icons/plus.svg").with_size(zpx(13.)))
                                .label(t("Add location")),
                            cx,
                        )
                        .on_click(move |_, window, cx| {
                            add_workbench.update(cx, |this, cx| on_add(this, window, cx));
                        }),
                    )
                    .child(
                        Button::new("settings-location-more")
                            .ghost()
                            .small()
                            .rounded(RADIUS_BUTTON)
                            .icon(icon("icons/more-horizontal.svg").with_size(zpx(14.)))
                            .dropdown_menu(move |menu, _, _| {
                                let workbench = restore_workbench.clone();
                                menu.min_w(zpx(180.)).item(
                                    PopupMenuItem::new(t("Restore defaults"))
                                        .disabled(!diverged)
                                        .on_click(move |_, window, cx| {
                                            workbench.update(cx, |this, cx| {
                                                on_restore(this, window, cx)
                                            });
                                        }),
                                )
                            }),
                    ),
            )
            .child(
                v_flex()
                    .id("settings-location-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(SPACE_XXL)
                    .pb(zpx(40.))
                    .gap(SPACE_XL)
                    .children(list),
            )
    }

    /// Settings → Remote hosts:SSH 会话聚合(阶段 1:只读镜像)。版式与
    /// Locations 页同一套:标题 + 说明,右侧低强调的 Sync now / Add host;host
    /// 列表是一张 popover 底的圆角卡,一行一台——名字为主信息、同步状态为
    /// muted 副信息(失败用 danger),`…` 菜单集中 Sync now / Remove,最右是
    /// 开关;添加走与 location 同材质的表单弹窗(2026-09-03 用户要求统一)。
    fn render_remotes(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let rows = self.workbench.read(cx).remote_hosts_snapshot();
        let syncing = self.workbench.read(cx).remote_sync_in_progress();
        let sync_workbench = self.workbench.clone();
        let add_workbench = self.workbench.clone();
        let has_hosts = !rows.is_empty();

        let row_elements: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(ix, row)| {
                let menu_workbench = self.workbench.clone();
                let toggle_workbench = self.workbench.clone();
                let menu_name = row.name.clone();
                let toggle_name = row.name.clone();
                let enabled = row.enabled;
                let menu = Button::new(("settings-remote-host-menu", ix))
                    .ghost()
                    .small()
                    .rounded(RADIUS_BUTTON)
                    .icon(icon("icons/more-horizontal.svg").with_size(zpx(14.)))
                    .dropdown_menu(move |menu, _, _| {
                        let sync_workbench = menu_workbench.clone();
                        let sync_name = menu_name.clone();
                        let remove_workbench = menu_workbench.clone();
                        let remove_name = menu_name.clone();
                        menu.min_w(zpx(180.))
                            .item(
                                PopupMenuItem::new(t("Sync now"))
                                    .disabled(syncing || !enabled)
                                    .on_click(move |_, _, cx| {
                                        let name = sync_name.to_string();
                                        sync_workbench.update(cx, |this, cx| {
                                            this.spawn_remote_sync(vec![name], cx)
                                        });
                                    }),
                            )
                            .separator()
                            .item(
                                PopupMenuItem::new(t("Remove")).on_click(move |_, window, cx| {
                                    let name = remove_name.clone();
                                    remove_workbench.update(cx, |this, cx| {
                                        this.confirm_remove_remote_host(name, window, cx)
                                    });
                                }),
                            )
                    });
                div()
                    .w_full()
                    .when(ix > 0, |this| this.border_t_1().border_color(theme.border))
                    .child(
                        h_flex()
                            .id(("settings-remote-host-row", ix))
                            .min_h(zpx(60.))
                            .w_full()
                            .px(SPACE_LG)
                            .gap(SPACE_MD)
                            .items_center()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(zpx(3.))
                                    .child(
                                        div()
                                            .w_full()
                                            .truncate()
                                            .text_size(FONT_BODY)
                                            .text_color(if enabled {
                                                theme.foreground
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .child(row.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .truncate()
                                            .text_size(FONT_CAPTION)
                                            .text_color(if row.failed && enabled {
                                                theme.danger
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .child(row.status.clone()),
                                    ),
                            )
                            .child(menu)
                            .child(
                                Switch::new(("settings-remote-host-enabled", ix))
                                    .checked(enabled)
                                    .small()
                                    .tooltip(if enabled {
                                        t("Disable host")
                                    } else {
                                        t("Enable host")
                                    })
                                    .on_click(move |checked, window, cx| {
                                        let enabled = *checked;
                                        toggle_workbench.update(cx, |this, cx| {
                                            this.set_remote_host_enabled(
                                                toggle_name.as_ref(),
                                                enabled,
                                                window,
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    )
                    .into_any_element()
            })
            .collect();

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme.background)
            .child(
                h_flex()
                    .flex_shrink_0()
                    .px(SPACE_XXL)
                    .pt(SETTINGS_PAGE_TOP)
                    .pb(SPACE_XL)
                    .gap(SPACE_LG)
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(zpx(5.))
                            .child(
                                div()
                                    .text_size(FONT_TITLE)
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child(t("Remote hosts")),
                            )
                            .child(
                                div()
                                    .text_size(FONT_CAPTION)
                                    .text_color(theme.muted_foreground)
                                    .child(
                                        "Mirror agent sessions from other machines over SSH. \
                                         Read-only: nothing on the remote is ever written.",
                                    ),
                            ),
                    )
                    .when(has_hosts, |this| {
                        this.child(
                            settings_button(
                                Button::new("settings-sync-remotes")
                                    .icon(icon("icons/refresh-cw.svg").with_size(zpx(13.)))
                                    .label(if syncing { t("Syncing…") } else { t("Sync now") }),
                                cx,
                            )
                            .disabled(syncing)
                            .on_click(move |_, _, cx| {
                                sync_workbench
                                    .update(cx, |this, cx| this.sync_all_remote_hosts(cx));
                            }),
                        )
                    })
                    .child(
                        settings_button(
                            Button::new("settings-add-remote-host")
                                .icon(icon("icons/plus.svg").with_size(zpx(13.)))
                                .label(t("Add host")),
                            cx,
                        )
                        .on_click(move |_, window, cx| {
                            add_workbench
                                .update(cx, |this, cx| this.open_add_remote_host_form(window, cx));
                        }),
                    ),
            )
            .child(
                v_flex()
                    .id("settings-remote-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(SPACE_XXL)
                    .pb(zpx(40.))
                    .gap(SPACE_XL)
                    .when(has_hosts, |this| {
                        this.child(
                            v_flex()
                                .w_full()
                                // 同 Connect 页:overflow_hidden 的卡在滚动列里 min-height
                                // 视为 0,host 一多会被压扁裁切而不是滚动
                                .flex_shrink_0()
                                .overflow_hidden()
                                .rounded(theme.radius_lg)
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.popover)
                                .children(row_elements),
                        )
                    })
                    .when(!has_hosts, |this| {
                        this.child(
                            div()
                                .text_size(FONT_CAPTION)
                                .text_color(theme.muted_foreground)
                                .child(t("No remote hosts yet. Add one to mirror its sessions into Wake.")),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if crate::ui_zoom::changed(&mut self.zoom) {
            crate::ui_zoom::move_traffic_lights(crate::ui_zoom::SETTINGS_LIGHTS_TOP, window);
        }
        let background = cx.theme().background;
        let foreground = cx.theme().foreground;
        let sidebar = self.render_sidebar(window, cx);
        let selected_page = self.workbench.read(cx).settings_page();
        let content = match selected_page {
            SettingsPage::General => self.render_general(cx),
            SettingsPage::Appearance => self.render_appearance(cx),
            SettingsPage::Locations => self.render_locations(cx).into_any_element(),
            SettingsPage::MemoryLocations => self.render_memory_locations(cx).into_any_element(),
            SettingsPage::Remotes => self.render_remotes(cx),
            SettingsPage::Connect => self.render_connect(cx),
            #[cfg(unix)]
            SettingsPage::Company => self.render_company(cx),
            SettingsPage::Data => self.render_data(cx),
            SettingsPage::Updates => self.render_updates(cx),
            SettingsPage::About => self.render_about(cx),
        };
        div()
            .id("wake-settings")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &OpenSettings, _window, cx| {
                this.workbench
                    .update(cx, |workbench, cx| workbench.open_settings(cx));
            }))
            .on_action(cx.listener(|this, _: &OpenAbout, _window, cx| {
                this.workbench
                    .update(cx, |workbench, cx| workbench.open_about(cx));
            }))
            .on_action(cx.listener(|this, _: &OpenUpdates, _window, cx| {
                this.workbench
                    .update(cx, |workbench, cx| workbench.open_updates(cx));
            }))
            .size_full()
            .bg(background)
            .text_color(foreground)
            .child(h_flex().size_full().child(sidebar).child(content))
            .children(overlay_layers(window, cx))
    }
}
