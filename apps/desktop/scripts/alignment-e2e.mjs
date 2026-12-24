// Alignment E2E — verifies the three unified-table requirements across every
// data tab, plus navigation and header contracts for all nine pages.
//
// Requirements under test (per tab):
//   req1  Row selection checkbox is hidden by default and revealed on row hover.
//   req2  Row checkbox sits on the same vertical line as the bottom-bar checkbox.
//   req3  The tab header (page title + any list/section/column header) shares a
//         vertical line with the row's first text column (NOT the checkbox).
//   req4  The bottom action bar uses uniform padding (top = bottom = left = right),
//         its height equals top padding + bottom padding + checkbox height, the
//         checkbox sits that same distance from the bar's top/left/bottom edges and
//         from the selected-count label, and outer right/bottom inset match the page
//         (left inset follows the selection-rail gutter).
//   req5  Vertical scroll may overscroll; horizontal scroll must not. The table
//         column header is a sticky element inside the single scroller and stays
//         pinned to the top while the body scrolls.
//   req6  Row separator lines start on the same vertical line as the row text.
//   req7  Table header bottom rule starts on the text rail (not full bleed); grouped
//         section headers show an item count matching their rows (Skills).
//   req8  Active-row hover/selection highlights inset 1px from the row top so adjacent
//         active rows keep a visible gap; frozen columns hide their own separator
//         shadows so the sticky segment reads as one continuous highlight.
//   bug24 Prompt row actions fit their cell and keep the more-actions hover
//         background inside the row's right edge.
//   bug25 Grouped frozen-table scroll panes keep their sticky group spacer at
//         the same viewport edge while the body scrolls vertically.
//   bugN  Frozen-column regression checks cover scroll bleed, marquee selection,
//         sticky headers, active-row seams and frozen/scroll row height sync.
//
// The app talks to a mocked `__TAURI_INTERNALS__.invoke`, so the test is fast,
// deterministic and self-contained (no cargo / real data). Run with:
//   npm run e2e:align        (from apps/desktop)
//   npm run e2e:frozen       (frozen-table capability contract only)
//
// The run collects EVERY failure across EVERY tab before throwing, so a single
// run reports the full picture instead of stopping at the first mismatch.

import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { writeStderr, writeStdout } from "./stdio.mjs";

const require = createRequire(import.meta.url);
const appDir = join(dirname(fileURLToPath(import.meta.url)), "..");

// Pixel tolerance for "same vertical line" checks. Sub-pixel rounding from the
// browser layout engine makes a hard 0px assertion flaky; 1.5px keeps the
// intent (visually identical) while tolerating rounding.
const TOLERANCE = 1.5;
const PORT = 5193;
const mcpOnly = process.argv.includes("--mcp-only");
const frozenOnly = process.argv.includes("--frozen-only") || mcpOnly;

function loadPlaywrightCore() {
  try {
    return require("playwright-core");
  } catch {
    return createRequire("/opt/homebrew/lib/node_modules/playwright/package.json")("playwright-core");
  }
}

function chromiumExecutablePath() {
  const cached = join(
    homedir(),
    "Library/Caches/ms-playwright/chromium-1223/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
  );
  if (existsSync(cached)) return cached;
  const chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
  if (existsSync(chrome)) return chrome;
  return null;
}

// ----- fabricated report (matches the shapes each normalizer/column reads) ---
function buildReport() {
  const skills = [
    { id: "alpha-skill", installationId: "installation-alpha", name: "alpha-skill", description: "First local skill.", agents: ["codex", "cursor"], tags: [], dependencies: [], dependents: [], dependencyIds: [], dependentIds: [], is_wrapper: false, visibility: "manual", source_summary: "github", install_targets: ["shared"], update_status: "update-available", is_system: false, paths: [{ path: "/Users/dev/.cursor/projects/project-1/.cursor/skills/alpha/SKILL.md", root: "/Users/dev/.cursor/projects/project-1/.cursor/skills", scope: "project", agent: "cursor", install_target: "cursor:project", source_kind: "github", symlink_status: "fixture", update_status: "update-available", sha256: "skill-sha-alpha", tags: [], effective_visibility: "manual" }] },
    { id: "beta-skill", installationId: "installation-beta", name: "beta-skill", description: "Second local skill.", agents: ["codex"], tags: [], dependencies: [], dependents: [], dependencyIds: [], dependentIds: [], is_wrapper: false, visibility: "auto", source_summary: "local", install_targets: ["shared"], update_status: "local", is_system: false, paths: [{ path: "/Users/dev/.claude/skills/beta/SKILL.md", root: "/Users/dev/.claude/skills", scope: "global", agent: "claude", install_target: "claude:global", source_kind: "local", symlink_status: "fixture", update_status: "local", sha256: "skill-sha-beta", tags: [], effective_visibility: "auto" }] },
    { id: "system-skill", installationId: "installation-system", name: "system-skill", description: "Managed system skill.", agents: ["codex"], tags: [], dependencies: [], dependents: [], dependencyIds: [], dependentIds: [], is_wrapper: false, visibility: "auto", source_summary: "system", install_targets: ["codex"], update_status: "local", is_system: true, paths: [{ path: "/Users/dev/.codex/skills/system/SKILL.md", root: "/Users/dev/.codex/skills", scope: "global", agent: "codex", install_target: "codex:global", source_kind: "system" }] },
  ];
  for (const skill of skills) {
    skill.paths = skill.paths.map((path) => ({
      ...path,
      symlink_status: "fixture",
      update_status: skill.update_status,
      sha256: `skill-sha-${skill.id}`,
      tags: [],
      effective_visibility: skill.visibility,
    }));
  }
  const prompts = Array.from({ length: 12 }, (_, i) => ({
    id: `prompt-${i + 1}`,
    title: `Prompt number ${i + 1}`,
    tags: ["smoke"],
    body: `Body for prompt ${i + 1}.`,
    created_at: `2026-06-0${i + 1}T09:00:00`,
    updated_at: `2026-06-2${i}T10:00:00`,
  }));
  const sessions = Array.from({ length: 100 }, (_, i) => ({
    id: `session-${i + 1}`,
    title: `Session number ${i + 1}`,
    agent: ["cursor", "codex"][i % 2],
    project: `/Users/dev/project-${i + 1}`,
    started_at: `2026-06-${String((i % 28) + 1).padStart(2, "0")}T09:00:00`,
    updated_at: `2026-06-${String((i % 28) + 1).padStart(2, "0")}T18:00:00`,
    path: `/tmp/session-${i + 1}.jsonl`,
    message_count: 10 + i,
    turn_count: 3 + i,
  }));
  const rules = Array.from({ length: 80 }, (_, i) => {
    const path = `/Users/dev/.cursor/rules/rule-${i + 1}.mdc`;
    return {
      resolved_path: path,
      sources: [{
        agent: ["cursor", "codex", "claude"][i % 3],
        kind: ["Always", "Auto", "Manual"][i % 3],
        scope: ["project", "global"][i % 2],
        path,
      }],
      sha256: `rule-sha-${i + 1}`,
    };
  });
  const hooks = Array.from({ length: 12 }, (_, i) => ({
    id: `hook-${i + 1}`,
    event: `event-${i + 1}`,
    agent: ["cursor", "codex", "claude"][i % 3],
    matcher: "*",
    enabled: i % 2 === 0,
    needs_review: false,
    command: `echo hook-${i + 1}`,
    path: `/Users/dev/.claude/hooks.json`,
    trust_hash: `hook-trust-${i + 1}`,
    hook_type: "command",
  }));
  const mcp = Array.from({ length: 12 }, (_, i) => ({
    id: `mcp-${i + 1}`,
    agent: i < 2 ? "cursor" : ["cursor", "codex", "claude"][i % 3],
    name: i < 2 ? "cursor-app-control" : `mcp-server-${i + 1}`,
    scope: i < 2 ? `project-${i + 1}` : "global",
    transport: i < 2 ? "cursor-plugin" : ["stdio", "http"][i % 2],
    enabled: i < 2 || i % 2 === 0,
    status: i < 2 ? "configured" : ["running", "stopped"][i % 2],
    path: i < 2
      ? `/Users/dev/.cursor/projects/project-${i + 1}/mcps/cursor-app-control/SERVER_METADATA.json`
      : `/Users/dev/.cursor/mcp-${i + 1}.json`,
    trust_hash: `mcp-trust-${i + 1}`,
  }));
  return {
    skills: { skills },
    prompts: { prompts },
    sessions: { sessions },
    rules: { rules },
    hooks: { hooks },
    mcp: { servers: mcp },
    agents: {
      agents: [
        { kind: "claude", name: "Claude Code", installed: true },
        { kind: "unknown", name: "Ghost Agent", installed: false },
      ],
    },
  };
}

const tabs = [
  { id: "skills", nav: "Skills", heading: "Skills", compact: false, selectable: true, listHeader: "section", tableHeader: false, frozen: true },
  { id: "prompts", nav: "Prompts", heading: "Prompts", compact: false, selectable: true, listHeader: "table", tableHeader: true, frozen: false },
  { id: "sessions", nav: "Sessions", heading: "Sessions", compact: true, selectable: false, listHeader: "table", tableHeader: true, frozen: true },
  { id: "rules", nav: "Rules", heading: "Rules", compact: true, selectable: true, listHeader: "table", tableHeader: true, frozen: true },
  { id: "hooks", nav: "Hooks", heading: "Hooks", compact: true, selectable: true, listHeader: "table", tableHeader: true, frozen: true },
  { id: "mcp", nav: "MCPs", heading: "MCP", compact: true, selectable: true, listHeader: "table", tableHeader: true, frozen: true },
];

const failures = [];
const runtimePageErrors = [];
function check(tab, requirement, condition, detail) {
  const status = condition ? "ok " : "FAIL";
  writeStdout(`  [${status}] ${tab} ${requirement}: ${detail}`);
  if (!condition) failures.push(`${tab} ${requirement}: ${detail}`);
}

async function runPageHeaderChecks(page, tab, heading, expectedCompact) {
  const metrics = await page.locator(".pageHeader").first().evaluate((node) => {
    const style = getComputedStyle(node);
    const rootStyle = getComputedStyle(document.documentElement);
    const toPx = (value) => Number.parseFloat(value) || 0;
    return {
      title: node.querySelector("h1")?.textContent?.trim() ?? "",
      titleTop: node.querySelector("h1")?.getBoundingClientRect().top ?? 0,
      compact: node.classList.contains("compact"),
      height: node.getBoundingClientRect().height,
      paddingTop: toPx(style.paddingTop),
      paddingBottom: toPx(style.paddingBottom),
      marginBottom: toPx(style.marginBottom),
      pageTopInset: toPx(rootStyle.getPropertyValue("--page-top-inset")),
      pageHeaderBottomInset: toPx(rootStyle.getPropertyValue("--page-header-bottom-inset")),
      controlHeight: toPx(rootStyle.getPropertyValue("--control-height")),
      parentPaddingTop: toPx(getComputedStyle(node.parentElement ?? node).paddingTop),
      parentClass: (node.parentElement ?? node).className,
    };
  });
  check(tab, "header-title", metrics.title === heading, `title ${JSON.stringify(metrics.title)}`);
  check(tab, "header-mode", metrics.compact === expectedCompact, `compact ${metrics.compact}, expected ${expectedCompact}`);
  check(tab, "header-visible", metrics.height > 0, `height ${metrics.height}px`);
  check(
    tab,
    "header-title-top",
    metrics.pageTopInset > 0 && Math.abs(metrics.titleTop - metrics.pageTopInset) <= TOLERANCE,
    `title top ${metrics.titleTop}px vs ${metrics.pageTopInset}px`,
  );
  if (tab === "mcp") {
    check(tab, "header-split-pane", metrics.parentClass.includes("mcpListPane"), `parent class ${metrics.parentClass}`);
  }
  const bottomSpaceMatches = expectedCompact
    ? Math.abs(metrics.paddingBottom - metrics.pageHeaderBottomInset) <= TOLERANCE && metrics.marginBottom <= TOLERANCE
    : metrics.paddingBottom <= TOLERANCE && Math.abs(metrics.marginBottom - metrics.pageHeaderBottomInset) <= TOLERANCE;
  check(
    tab,
    "header-bottom-space",
    metrics.pageHeaderBottomInset > 0 && bottomSpaceMatches,
    `${expectedCompact ? "padding-bottom" : "margin-bottom"} ${expectedCompact ? metrics.paddingBottom : metrics.marginBottom}px vs ${metrics.pageHeaderBottomInset}px`,
  );
  if (expectedCompact) {
    const expectedHeight = metrics.pageTopInset + metrics.pageHeaderBottomInset + metrics.controlHeight;
    check(
      tab,
      "header-compact-height",
      expectedHeight > 0 && Math.abs(metrics.height - expectedHeight) <= TOLERANCE,
      `height ${metrics.height}px vs shared compact height ${expectedHeight}px`,
    );
    check(
      tab,
      "header-top-space",
      metrics.pageTopInset > 0 && Math.abs(metrics.paddingTop - metrics.pageTopInset) <= TOLERANCE,
      `padding-top ${metrics.paddingTop}px vs ${metrics.pageTopInset}px`,
    );
  } else {
    check(
      tab,
      "header-parent-top-space",
      metrics.pageTopInset > 0 && Math.abs(metrics.parentPaddingTop - metrics.pageTopInset) <= TOLERANCE,
      `parent padding-top ${metrics.parentPaddingTop}px vs ${metrics.pageTopInset}px`,
    );
  }
}

async function runOverviewChecks(page) {
  await page.locator(".overviewSessionGrid").waitFor({ state: "visible", timeout: 5000 });
  const metrics = await page.evaluate(() => {
    const header = document.querySelector(".overviewPaneHeader");
    const rows = document.querySelectorAll(".overviewSessionRow");
    const lastRow = rows.item(rows.length - 1);
    if (!header || !lastRow) return { missing: true };
    return {
      missing: false,
      headerRight: header.getBoundingClientRect().right,
      rowRight: lastRow.getBoundingClientRect().right,
    };
  });
  check(
    "overview",
    "recent-sessions-action-alignment",
    metrics.missing !== true && Math.abs(metrics.headerRight - metrics.rowRight) <= TOLERANCE,
    metrics.missing === true
      ? "recent session header or row missing"
      : `header right ${metrics.headerRight}px vs last row right ${metrics.rowRight}px`,
  );
}

async function runBadgePaddingChecks(page) {
  const metrics = await page.evaluate(() => {
    const badge = document.createElement("span");
    badge.className = "badge";
    badge.style.position = "fixed";
    badge.style.top = "0";
    badge.style.left = "0";
    badge.style.opacity = "0.02";
    badge.innerHTML = `
      <i aria-hidden="true" style="width:14px;height:14px;flex:0 0 14px;border-radius:999px;background:currentColor"></i>
      <span>Installed</span>
    `;
    document.body.appendChild(badge);

    const icon = badge.querySelector("i");
    const badgeBox = badge.getBoundingClientRect();
    const iconBox = icon.getBoundingClientRect();
    const style = getComputedStyle(badge);
    const result = {
      paddingTop: parseFloat(style.paddingTop),
      paddingRight: parseFloat(style.paddingRight),
      paddingBottom: parseFloat(style.paddingBottom),
      paddingLeft: parseFloat(style.paddingLeft),
      iconTop: iconBox.top - badgeBox.top,
      iconLeft: iconBox.left - badgeBox.left,
    };
    badge.remove();
    return result;
  });
  const padding = [metrics.paddingTop, metrics.paddingRight, metrics.paddingBottom, metrics.paddingLeft];
  check(
    "shared-badge",
    "padding-uniform",
    new Set(padding).size === 1,
    `top ${metrics.paddingTop}px right ${metrics.paddingRight}px bottom ${metrics.paddingBottom}px left ${metrics.paddingLeft}px`,
  );
  check(
    "shared-badge",
    "circular-icon-inset",
    Math.abs(metrics.iconTop - metrics.iconLeft) <= TOLERANCE,
    `icon top ${metrics.iconTop}px vs left ${metrics.iconLeft}px`,
  );
}

async function runOverviewUsageChecks(page) {
  const loadingChart = page.locator('section.chartFrame[aria-label="Loading usage chart"]');
  await loadingChart.waitFor({ state: "visible", timeout: 5000 });
  const loadingMetrics = await loadingChart.evaluate((node) => {
    const legend = node.querySelector(".chartLegend");
    const plot = node.querySelector(".overviewAnalyticsLoadingDots");
    return {
      frameHeight: node.getBoundingClientRect().height,
      legendHeight: legend?.getBoundingClientRect().height ?? 0,
      plotHeight: plot?.getBoundingClientRect().height ?? 0,
    };
  });

  const refreshState = await page.getByRole("button", { name: "Refresh analytics" }).evaluate((button) => ({
    ariaBusy: button.getAttribute("aria-busy"),
    disabled: button.disabled,
    hasLoadingIcon: Boolean(button.querySelector(".loadingIcon")),
    hasInternalIndexingCopy: document.querySelector(".overviewAnalytics")?.textContent?.includes("older sessions") ?? false,
  }));
  check(
    "overview",
    "background-analytics-refresh-indicator",
    refreshState.ariaBusy === "true"
      && refreshState.disabled
      && refreshState.hasLoadingIcon
      && !refreshState.hasInternalIndexingCopy,
    `busy ${refreshState.ariaBusy}, disabled ${refreshState.disabled}, loading icon ${refreshState.hasLoadingIcon}, internal copy ${refreshState.hasInternalIndexingCopy}`,
  );
  await page.evaluate(() => window.__releaseAnalyticsOverview?.());
  const loadedChart = page.locator('section.chartFrame[aria-label*="trend grouped"]').first();
  await loadedChart.waitFor({ state: "visible", timeout: 5000 });
  const loadedMetrics = await loadedChart.evaluate((node) => {
    const legend = node.querySelector(".chartLegend");
    const plot = node.querySelector(".overviewTrendPlotLayout");
    return {
      frameHeight: node.getBoundingClientRect().height,
      legendHeight: legend?.getBoundingClientRect().height ?? 0,
      plotHeight: plot?.getBoundingClientRect().height ?? 0,
    };
  });
  check(
    "overview",
    "usage-loading-height",
    Math.abs(loadingMetrics.frameHeight - loadedMetrics.frameHeight) <= TOLERANCE
      && Math.abs(loadingMetrics.legendHeight - loadedMetrics.legendHeight) <= TOLERANCE
      && Math.abs(loadingMetrics.plotHeight - loadedMetrics.plotHeight) <= TOLERANCE,
    `loading frame/legend/plot ${loadingMetrics.frameHeight}/${loadingMetrics.legendHeight}/${loadingMetrics.plotHeight}px vs loaded ${loadedMetrics.frameHeight}/${loadedMetrics.legendHeight}/${loadedMetrics.plotHeight}px`,
  );

  await page.setViewportSize({ width: 720, height: 1024 });
  await page.waitForFunction(() => {
    const legend = document.querySelector(".overviewAnalytics .chartLegend:not(.chartLegendEmpty)");
    return Boolean(legend && legend.getBoundingClientRect().width > 0);
  }, { timeout: 2000 });
  const overflowMetrics = await page.locator(".overviewAnalytics .chartLegend:not(.chartLegendEmpty)").evaluate((node) => {
    const style = getComputedStyle(node);
    const items = [...node.querySelectorAll(".chartLegendItem")];
    const tops = items.map((item) => item.getBoundingClientRect().top);
    return {
      flexWrap: style.flexWrap,
      overflowX: style.overflowX,
      whiteSpace: style.whiteSpace,
      clientWidth: node.clientWidth,
      scrollWidth: node.scrollWidth,
      clientHeight: node.clientHeight,
      scrollHeight: node.scrollHeight,
      itemTopDelta: tops.length ? Math.max(...tops) - Math.min(...tops) : 0,
    };
  });
  check(
    "overview",
    "usage-legend-single-line-scroll",
    overflowMetrics.flexWrap === "nowrap"
      && overflowMetrics.whiteSpace === "nowrap"
      && ["auto", "scroll"].includes(overflowMetrics.overflowX)
      && overflowMetrics.scrollWidth > overflowMetrics.clientWidth
      && overflowMetrics.itemTopDelta <= TOLERANCE
      && overflowMetrics.scrollHeight <= overflowMetrics.clientHeight,
    `wrap ${overflowMetrics.flexWrap}, white-space ${overflowMetrics.whiteSpace}, overflow-x ${overflowMetrics.overflowX}, width ${overflowMetrics.clientWidth}/${overflowMetrics.scrollWidth}, height ${overflowMetrics.clientHeight}/${overflowMetrics.scrollHeight}, item top delta ${overflowMetrics.itemTopDelta}px`,
  );
  await page.setViewportSize({ width: 1440, height: 1024 });
}

async function runReq8NonFrozenFixture(page) {
  await page.evaluate(() => {
    if (document.getElementById("align-req8-fixture")) return;
    const fixture = document.createElement("div");
    fixture.id = "align-req8-fixture";
    fixture.className = "dataTableShell";
    fixture.style.cssText = [
      "position:fixed",
      "top:0",
      "left:0",
      "width:860px",
      "opacity:0.02",
      "z-index:99999",
      "pointer-events:auto",
      "--data-grid-columns:var(--data-table-selection-col) minmax(220px, 1fr) minmax(160px, 1fr)",
    ].join(";");
    fixture.innerHTML = `
      <div class="dataTableBody listSurface">
        <div class="dataTableRowSlot">
          <div class="dataRow rowFrame rowSelected" data-row-selectable="true" data-row-id="req8-a">
            <span class="rowSelectionPlaceholder" aria-hidden="true"></span>
            <div class="dataCell"><span class="dataCellTitle">Req8 row A</span></div>
            <div class="dataCell"><span class="dataCellText">Column B</span></div>
          </div>
        </div>
        <div class="dataTableRowSlot">
          <div class="dataRow rowFrame" data-row-selectable="true" data-row-id="req8-b">
            <span class="rowSelectionPlaceholder" aria-hidden="true"></span>
            <div class="dataCell"><span class="dataCellTitle">Req8 row B</span></div>
            <div class="dataCell"><span class="dataCellText">Column B</span></div>
          </div>
        </div>
      </div>
    `;
    document.body.appendChild(fixture);
  });

  await page.locator("#align-req8-fixture .dataRow.rowFrame").nth(1).hover();
  await page.waitForFunction(() => {
    const hovered = document.querySelector("#align-req8-fixture .dataRow.rowFrame:hover");
    return hovered && getComputedStyle(hovered, "::after").backgroundColor !== "rgba(0, 0, 0, 0)"
      && getComputedStyle(hovered, "::after").backgroundColor !== "transparent";
  }, { timeout: 2000 }).catch(() => {});

  const fixtureMetrics = await page.evaluate(() => {
    const isTransparent = (bg) => !bg || bg === "transparent" || bg === "rgba(0, 0, 0, 0)";
    const fixture = document.getElementById("align-req8-fixture");
    const selected = fixture?.querySelector(".dataRow.rowSelected");
    const hovered = fixture?.querySelector(".dataRow.rowFrame:hover");
    if (!fixture || !selected || !hovered) return { missing: true };
    const afterTop = (row) => parseFloat(getComputedStyle(row, "::after").top);
    return {
      missing: false,
      hasFrozenShell: fixture.classList.contains("dataTableShell--frozen"),
      hasFrozenCell: Boolean(hovered.querySelector(".dataCell[data-frozen]")),
      selectedAfterTop: afterTop(selected),
      hoveredAfterTop: afterTop(hovered),
      hoveredBeforeTransparent: isTransparent(getComputedStyle(hovered, "::before").backgroundColor),
      hoveredAfterBg: getComputedStyle(hovered, "::after").backgroundColor,
    };
  });

  check("fixture", "req8-nonfrozen-shell", fixtureMetrics.missing !== true && fixtureMetrics.hasFrozenShell === false, `fixture frozen shell ${fixtureMetrics.hasFrozenShell}`);
  check("fixture", "req8-nonfrozen-no-frozen-cell", fixtureMetrics.missing !== true && fixtureMetrics.hasFrozenCell === false, `fixture frozen cell ${fixtureMetrics.hasFrozenCell}`);
  check(
    "fixture",
    "req8-nonfrozen-hover-inset",
    fixtureMetrics.missing !== true && Math.abs(fixtureMetrics.hoveredAfterTop - 1) <= TOLERANCE,
    `hovered ::after top ${fixtureMetrics.hoveredAfterTop}px should be 1px`,
  );
  check(
    "fixture",
    "req8-nonfrozen-selected-inset",
    fixtureMetrics.missing !== true && Math.abs(fixtureMetrics.selectedAfterTop - 1) <= TOLERANCE,
    `selected ::after top ${fixtureMetrics.selectedAfterTop}px should be 1px`,
  );
  check(
    "fixture",
    "req8-nonfrozen-adjacent-gap",
    fixtureMetrics.missing !== true && fixtureMetrics.hoveredBeforeTransparent === true,
    `separator above hovered row transparent=${fixtureMetrics.hoveredBeforeTransparent}`,
  );

  await page.mouse.move(0, 0);
  await page.evaluate(() => document.getElementById("align-req8-fixture")?.remove());
}

async function runFrozenNativeHoverParityFixture(page) {
  await page.evaluate(() => {
    if (document.getElementById("align-frozen-hover-fixture")) return;
    const fixture = document.createElement("div");
    fixture.id = "align-frozen-hover-fixture";
    fixture.className = "dataTableShell dataTableShell--frozen";
    fixture.style.cssText = [
      "position:fixed",
      "top:4px",
      "left:0",
      "width:860px",
      "height:58px",
      "opacity:0.02",
      "z-index:99999",
      "pointer-events:auto",
      "--data-freeze-column-width:320px",
      "--data-table-text-rail-indent:0px",
      "--data-table-freeze-pane-width:320px",
      "--data-table-split-scroll-leading-gap:12px",
      "--data-table-table-row-height:58px",
      "--data-table-selection-col:24px",
      "--data-table-row-track-gap:0px",
      "--data-table-cell-gap:0px",
      "--page-row-checkbox-offset:0px",
      "--data-table-row-hover-bg:rgba(255, 0, 0, 0.2)",
    ].join(";");
    fixture.innerHTML = `
      <div class="dataTableSplitSurface">
        <div class="dataTableFrozenPane">
          <div class="dataTableBody">
            <div class="dataTableRowSlot">
              <div class="dataRow rowFrame dataRow--frozenPane" data-row-id="frozen-hover">
                <div class="dataCell" data-frozen><span class="dataCellText">Frozen</span></div>
              </div>
            </div>
          </div>
        </div>
        <div class="dataTableScrollPane">
          <div class="dataTableBody">
            <div class="dataTableRowSlot">
              <div class="dataRow rowFrame dataRow--scrollPane" data-row-id="frozen-hover">
                <div class="dataCell"><span class="dataCellText">Scroll</span></div>
              </div>
            </div>
          </div>
        </div>
      </div>
    `;
    document.body.appendChild(fixture);
  });

  const frozenRow = page.locator("#align-frozen-hover-fixture .dataRow--frozenPane");
  await frozenRow.hover({ force: true });
  const nativeHoverMetrics = await page.evaluate(() => {
    const transparent = (value) => !value
      || value === "transparent"
      || value === "rgba(0, 0, 0, 0)"
      || /\/\s*0\)?$/.test(value);
    const frozen = document.querySelector("#align-frozen-hover-fixture .dataRow--frozenPane");
    const scroll = document.querySelector("#align-frozen-hover-fixture .dataRow--scrollPane");
    if (!frozen || !scroll) return { missing: true };
    return {
      missing: false,
      frozenHover: frozen.matches(":hover"),
      scrollHover: scroll.matches(":hover"),
      frozenBg: getComputedStyle(frozen, "::after").backgroundColor,
      scrollBg: getComputedStyle(scroll, "::after").backgroundColor,
      frozenTransparent: transparent(getComputedStyle(frozen, "::after").backgroundColor),
      scrollTransparent: transparent(getComputedStyle(scroll, "::after").backgroundColor),
    };
  });
  check(
    "fixture",
    "frozen-native-hover-parity",
    nativeHoverMetrics.missing !== true
      && nativeHoverMetrics.frozenHover === true
      && nativeHoverMetrics.scrollHover === false
      && nativeHoverMetrics.frozenTransparent === true
      && nativeHoverMetrics.scrollTransparent === true,
    nativeHoverMetrics.missing === true
      ? "missing frozen/scroll hover fixture"
      : `native hover ${nativeHoverMetrics.frozenHover}/${nativeHoverMetrics.scrollHover}, backgrounds ${nativeHoverMetrics.frozenBg}/${nativeHoverMetrics.scrollBg}`,
  );

  await page.evaluate(() => {
    const frozen = document.querySelector("#align-frozen-hover-fixture .dataRow--frozenPane");
    const scroll = document.querySelector("#align-frozen-hover-fixture .dataRow--scrollPane");
    frozen?.classList.add("rowHover");
    scroll?.classList.add("rowHover");
  });
  await page.waitForFunction(() => {
    const frozen = document.querySelector("#align-frozen-hover-fixture .dataRow--frozenPane");
    const scroll = document.querySelector("#align-frozen-hover-fixture .dataRow--scrollPane");
    if (!frozen || !scroll) return false;
    const frozenBg = getComputedStyle(frozen, "::after").backgroundColor;
    const scrollBg = getComputedStyle(scroll, "::after").backgroundColor;
    return frozenBg === scrollBg
      && frozenBg !== "transparent"
      && frozenBg !== "rgba(0, 0, 0, 0)";
  }, { timeout: 1500 }).catch(() => {});
  const syncedHoverMetrics = await page.evaluate(() => {
    const frozen = document.querySelector("#align-frozen-hover-fixture .dataRow--frozenPane");
    const scroll = document.querySelector("#align-frozen-hover-fixture .dataRow--scrollPane");
    if (!frozen || !scroll) return { missing: true };
    return {
      missing: false,
      frozenBg: getComputedStyle(frozen, "::after").backgroundColor,
      scrollBg: getComputedStyle(scroll, "::after").backgroundColor,
    };
  });
  check(
    "fixture",
    "frozen-rowHover-sync-still-active",
    syncedHoverMetrics.missing !== true
      && syncedHoverMetrics.frozenBg === syncedHoverMetrics.scrollBg
      && syncedHoverMetrics.frozenBg !== "transparent"
      && syncedHoverMetrics.frozenBg !== "rgba(0, 0, 0, 0)",
    syncedHoverMetrics.missing === true
      ? "missing frozen/scroll hover fixture"
      : `rowHover backgrounds ${syncedHoverMetrics.frozenBg}/${syncedHoverMetrics.scrollBg}`,
  );

  await page.mouse.move(0, 0);
  await page.evaluate(() => document.getElementById("align-frozen-hover-fixture")?.remove());
}

async function runReq8TabChecks(page, tab) {
  await page.keyboard.press("Escape").catch(() => {});
  await page.waitForFunction(
    () => !document.querySelector('[role="dialog"][data-state="open"]'),
    { timeout: 3000 },
  ).catch(() => {});

  const rows = page.locator(".dataRow.rowFrame");
  const rowCount = await rows.count();
  if (rowCount < 2) {
    check(tab.id, "req8-rows", false, `need at least 2 rows, found ${rowCount}`);
    return;
  }

  const injectedSelectedRowId = await page.evaluate(() => {
    if (document.querySelector(".dataRow.rowSelected")) return null;
    const row = document.querySelector('.dataRow[data-row-selectable="true"]') ?? document.querySelector(".dataRow.rowFrame");
    if (!row?.dataset.rowId) return null;
    document.querySelectorAll(`[data-row-id="${CSS.escape(row.dataset.rowId)}"]`).forEach((peer) => peer.classList.add("rowSelected"));
    return row.dataset.rowId;
  });

  await rows.nth(1).hover();
  await page.waitForFunction(() => {
    const hovered = document.querySelector(".dataRow.rowFrame:hover");
    if (!hovered) return false;
    const bg = getComputedStyle(hovered, "::after").backgroundColor;
    return bg !== "transparent" && bg !== "rgba(0, 0, 0, 0)";
  }, { timeout: 2000 }).catch(() => {});
  await page.evaluate((rowId) => {
    if (!rowId) return;
    document.querySelectorAll(`[data-row-id="${CSS.escape(rowId)}"]`).forEach((peer) => peer.classList.add("rowSelected"));
  }, injectedSelectedRowId);

  const metrics = await page.evaluate(() => {
    const isTransparent = (bg) => !bg || bg === "transparent" || bg === "rgba(0, 0, 0, 0)";
    const hasInsetStrip = (shadow) => Boolean(shadow && shadow !== "none" && shadow.includes("inset"));
    const measureRow = (row) => {
      if (!row) return null;
      const frozenCell = row.querySelector(".dataCell[data-frozen]");
      return {
        afterTop: parseFloat(getComputedStyle(row, "::after").top),
        beforeTransparent: isTransparent(getComputedStyle(row, "::before").backgroundColor),
        frozenCell: frozenCell
          ? {
            hasInsetStrip: hasInsetStrip(getComputedStyle(frozenCell).boxShadow),
            gapHasInsetStrip: hasInsetStrip(getComputedStyle(frozenCell, "::after").boxShadow),
          }
          : null,
      };
    };
    return {
      frozenShell: Boolean(document.querySelector(".dataTableShell--frozen")),
      selected: measureRow(document.querySelector(".dataRow.rowSelected")),
      hovered: measureRow(document.querySelector(".dataRow.rowFrame:hover")),
    };
  });

  check(
    tab.id,
    "req8-hover-inset",
    metrics.hovered && Math.abs(metrics.hovered.afterTop - 1) <= TOLERANCE,
    `hovered ::after top ${metrics.hovered?.afterTop}px should be 1px`,
  );
  check(
    tab.id,
    "req8-selected-inset",
    metrics.selected && Math.abs(metrics.selected.afterTop - 1) <= TOLERANCE,
    `selected ::after top ${metrics.selected?.afterTop}px should be 1px`,
  );
  check(
    tab.id,
    "req8-adjacent-gap",
    metrics.hovered && metrics.hovered.beforeTransparent === true,
    `separator above hovered row transparent=${metrics.hovered?.beforeTransparent}`,
  );

  if (tab.frozen) {
    check(tab.id, "req8-frozen-shell", metrics.frozenShell === true, `frozen shell ${metrics.frozenShell}`);
    check(
      tab.id,
      "req8-frozen-hover-no-strip",
      metrics.hovered?.frozenCell?.hasInsetStrip === false,
      `hovered frozen cell inset strip ${metrics.hovered?.frozenCell?.hasInsetStrip}`,
    );
    check(
      tab.id,
      "req8-frozen-gap-no-strip",
      metrics.hovered?.frozenCell?.gapHasInsetStrip === false,
      `hovered frozen gap inset strip ${metrics.hovered?.frozenCell?.gapHasInsetStrip}`,
    );
    check(
      tab.id,
      "req8-frozen-selected-no-strip",
      metrics.selected?.frozenCell?.hasInsetStrip === false,
      `selected frozen cell inset strip ${metrics.selected?.frozenCell?.hasInsetStrip}`,
    );
  } else {
    check(tab.id, "req8-no-frozen-shell", metrics.frozenShell === false, `frozen shell ${metrics.frozenShell}`);
    check(
      tab.id,
      "req8-no-frozen-cell",
      metrics.hovered?.frozenCell == null,
      `hovered frozen cell ${metrics.hovered?.frozenCell != null}`,
    );
  }

  await page.mouse.move(0, 0);
  await page.evaluate((rowId) => {
    if (!rowId) return;
    document.querySelectorAll(`[data-row-id="${CSS.escape(rowId)}"]`).forEach((peer) => peer.classList.remove("rowSelected"));
  }, injectedSelectedRowId);
}

async function runPromptRowActionsAlignmentChecks(page) {
  const row = page.locator('.dataRow[data-row-selectable="true"]').first();
  const actionsCell = row.locator('.dataCell[data-column="actions"]');
  const moreButton = actionsCell.locator('button[aria-label*="actions" i]');
  if (await moreButton.count() === 0) {
    check("prompts", "bug24-row-actions-alignment", false, "missing prompt row actions menu trigger");
    return;
  }

  await moreButton.hover({ force: true });
  const metrics = await page.evaluate(() => {
    const row = document.querySelector('.dataRow[data-row-selectable="true"]');
    const cell = row?.querySelector('.dataCell[data-column="actions"]');
    const group = cell?.querySelector(".rowActions");
    const more = cell?.querySelector('button[aria-label*="actions" i]');
    const copy = cell?.querySelector('button[aria-label*="Copy" i]');
    if (!row || !cell || !group || !more || !copy) return { missing: true };
    const round = (value) => Math.round(value * 100) / 100;
    const rowRect = row.getBoundingClientRect();
    const cellRect = cell.getBoundingClientRect();
    const groupRect = group.getBoundingClientRect();
    const moreRect = more.getBoundingClientRect();
    const copyRect = copy.getBoundingClientRect();
    const moreStyle = getComputedStyle(more);
    return {
      missing: false,
      rowRight: round(rowRect.right),
      cellRight: round(cellRect.right),
      groupRight: round(groupRect.right),
      moreRight: round(moreRect.right),
      moreWidth: round(moreRect.width),
      copyWidth: round(copyRect.width),
      actionGap: round(moreRect.left - copyRect.right),
      moreBackground: moreStyle.backgroundColor,
    };
  });
  const transparent = metrics.moreBackground === "transparent" || metrics.moreBackground === "rgba(0, 0, 0, 0)";
  check(
    "prompts",
    "bug24-row-actions-alignment",
    metrics.missing !== true
      && Math.abs(metrics.groupRight - metrics.cellRight) <= TOLERANCE
      && Math.abs(metrics.moreRight - metrics.cellRight) <= TOLERANCE
      && Math.abs(metrics.cellRight - metrics.rowRight) <= TOLERANCE
      && metrics.moreWidth === 32
      && metrics.copyWidth === 32
      && Math.abs(metrics.actionGap - 4) <= TOLERANCE
      && !transparent,
    metrics.missing === true
      ? "missing prompt row action buttons"
      : `row/cell/group/more right ${metrics.rowRight}/${metrics.cellRight}/${metrics.groupRight}/${metrics.moreRight}, button widths ${metrics.copyWidth}/${metrics.moreWidth}, gap ${metrics.actionGap}px, hover background ${metrics.moreBackground}`,
  );
  await page.mouse.move(0, 0);
}

async function runSessionLocatorChecks(page) {
  await page.evaluate(() => {
    const scroller = document.querySelector(".dataTableBodyScroll");
    if (!scroller) return;
    scroller.scrollTop = 0;
    scroller.dispatchEvent(new Event("scroll"));
    document.querySelectorAll(".dataRow.rowSelected").forEach((row) => row.classList.remove("rowSelected"));
  });
  await page.waitForTimeout(40);
  await page.locator(".dataRow--frozenPane .sessionTitleText").first().click();
  await page.evaluate(() => {
    const scroller = document.querySelector(".dataTableBodyScroll");
    if (!scroller) return;
    scroller.scrollTop = scroller.scrollHeight;
    scroller.dispatchEvent(new Event("scroll"));
  });
  const locatorRows = page.locator(".sessionLocatorRow");
  const locatorReady = await locatorRows.first().waitFor({ state: "visible", timeout: 2000 }).then(() => true).catch(() => false);
  if (!locatorReady) {
    check(
      "sessions",
      "session-locator-items",
      false,
      "session locator did not render after selecting a session and scrolling the list",
    );
    return;
  }
  await page.waitForFunction(
    () => document.querySelectorAll('.sessionLocatorRow[aria-current="true"]').length > 0,
    { timeout: 2000 },
  ).catch(() => {});
  const locatorCount = await locatorRows.count();
  const currentLocatorCount = await page.locator('.sessionLocatorRow[aria-current="true"]').count();
  check(
    "sessions",
    "session-locator-items",
    locatorCount === 5 && currentLocatorCount > 0,
    `${locatorCount} locator items, ${currentLocatorCount} current`,
  );
  await locatorRows.nth(2).hover();
  const locatorPreview = page.locator(".sessionLocatorPreview");
  const locatorPreviewText = (await locatorPreview.allTextContents()).join(" ");
  check(
    "sessions",
    "session-locator-preview",
    locatorPreviewText.includes("Locator prompt 3")
      && locatorPreviewText.includes("Locator response 3"),
    `preview text: ${locatorPreviewText}`,
  );
  const locatorPreviewLayout = await locatorPreview.evaluate((preview) => {
    const rect = preview.getBoundingClientRect();
    let ancestor = preview.parentElement;
    let clippingAncestor = "";
    while (ancestor) {
      const style = getComputedStyle(ancestor);
      const ancestorRect = ancestor.getBoundingClientRect();
      const clipsX = style.overflowX !== "visible"
        && (rect.left < ancestorRect.left || rect.right > ancestorRect.right);
      const clipsY = style.overflowY !== "visible"
        && (rect.top < ancestorRect.top || rect.bottom > ancestorRect.bottom);
      if (clipsX || clipsY) {
        clippingAncestor = ancestor.className || ancestor.tagName;
        break;
      }
      ancestor = ancestor.parentElement;
    }
    return {
      width: rect.width,
      inViewport: rect.left >= 0
        && rect.top >= 0
        && rect.right <= window.innerWidth
        && rect.bottom <= window.innerHeight,
      clippingAncestor,
    };
  });
  check(
    "sessions",
    "session-locator-preview-unclipped",
    locatorPreviewLayout.width >= 200
      && locatorPreviewLayout.inViewport
      && locatorPreviewLayout.clippingAncestor === "",
    `width ${locatorPreviewLayout.width}px, in viewport ${locatorPreviewLayout.inViewport}, clipping ancestor ${locatorPreviewLayout.clippingAncestor || "none"}`,
  );
  await locatorRows.nth(4).click();
  await page.waitForTimeout(40);
  check(
    "sessions",
    "session-locator-jump",
    await page.locator('[data-transcript-key="user-8"].transcriptTarget').count() === 1,
    "fifth locator jumps to user-8",
  );
  const firstLocatorBox = await locatorRows.first().boundingBox();
  const fourthLocatorBox = await locatorRows.nth(3).boundingBox();
  if (firstLocatorBox && fourthLocatorBox) {
    await page.mouse.move(firstLocatorBox.x + 3, firstLocatorBox.y + firstLocatorBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(fourthLocatorBox.x + 3, fourthLocatorBox.y + fourthLocatorBox.height / 2, { steps: 4 });
    await page.mouse.up();
  }
  check(
    "sessions",
    "session-locator-scrub",
    firstLocatorBox != null
      && fourthLocatorBox != null
      && await page.locator('[data-transcript-key="user-6"].transcriptTarget').count() === 1,
    "dragging from the first to fourth locator jumps to user-6",
  );
  const collapseButton = page.getByRole("button", { name: "Collapse session detail", exact: true });
  if (await collapseButton.count()) {
    await collapseButton.click({ force: true });
    await page.waitForFunction(
      () => document.querySelector(".transcriptPanelHost")?.classList.contains("collapsed") === true,
      { timeout: 2000 },
    ).catch(() => {});
    await page.waitForTimeout(100);
  }
}

async function runSessionSkillEvidenceChecks(page) {
  const rows = page.locator(".dataTableFrozenPane .dataRow[data-row-id]");
  const targetRow = rows.nth(1);
  const rowKey = await targetRow.getAttribute("data-row-id");
  const sessionId = rowKey ? (() => {
    try {
      const parsed = JSON.parse(rowKey);
      return Array.isArray(parsed) ? parsed[1] : rowKey;
    } catch {
      return rowKey;
    }
  })() : null;
  if (!sessionId) {
    check("sessions", "skills-used-evidence-row", false, "missing second session row for skill evidence fixture");
    return;
  }

  await page.evaluate((id) => window.__setSkillEvidenceSession?.(id), sessionId);
  await targetRow.locator(".sessionTitleText").click();
  const skillsTrigger = page.getByRole("button", { name: "Show skills used", exact: true });
  const triggerReady = await skillsTrigger.waitFor({ state: "visible", timeout: 3000 }).then(() => true).catch(() => false);
  if (!triggerReady) {
    check("sessions", "skills-used-evidence-trigger", false, "Skills Used trigger did not render");
    await page.evaluate(() => window.__clearSkillEvidenceSession?.());
    return;
  }
  await skillsTrigger.click();

  const skillChip = page.locator(".sessionSkillChip").filter({ hasText: "tutti-test-audit" });
  const chipReady = await skillChip.waitFor({ state: "visible", timeout: 3000 }).then(() => true).catch(() => false);
  if (!chipReady) {
    check("sessions", "skills-used-evidence-chip", false, "Skills Used did not render tutti-test-audit");
    await page.evaluate(() => window.__clearSkillEvidenceSession?.());
    return;
  }
  check(
    "sessions",
    "skills-used-evidence-chip",
    await skillChip.count() === 1,
    "Skills Used shows tutti-test-audit",
  );

  const jumpButton = page.getByRole(
    "button",
    { name: "Go to tutti-test-audit usage in transcript", exact: true },
  );
  await jumpButton.click();
  await page.waitForFunction(
    () => document.querySelector(".toolCall.transcriptTarget")?.textContent?.includes("tutti-test-audit") === true,
    { timeout: 3000 },
  );
  const highlightedTool = page.locator(".toolCall.transcriptTarget");
  const highlightedText = await highlightedTool.first().textContent();
  check(
    "sessions",
    "skills-used-evidence-jump",
    await highlightedTool.count() === 1 && highlightedText?.includes("tutti-test-audit") === true,
    "right-side action loads and highlights the matching tool call",
  );
  const cursors = await page.evaluate(() => window.__alignmentMockDiagnostics?.().skillEvidenceTranscriptCursors ?? []);
  check(
    "sessions",
    "skills-used-evidence-load-more",
    cursors.includes("skill-evidence-page-2"),
    `transcript cursors: ${cursors.join(", ") || "none"}`,
  );

  await page.evaluate(() => window.__clearSkillEvidenceSession?.());
  await rows.first().locator(".sessionTitleText").click();
  await page.getByText("Locator prompt 1", { exact: true }).waitFor({ state: "visible", timeout: 3000 });
}

async function runFrozenCapabilityChecks(page, tab) {
  if (!tab.frozen) return;

  const shell = page.locator(".dataTableShell--frozen");
  const scroller = page.locator(".dataTableBodyScroll");
  await shell.waitFor({ state: "visible", timeout: 3000 });
  await scroller.waitFor({ state: "visible", timeout: 3000 });

  const overflowFixture = await page.evaluate(() => {
    const table = document.querySelector(".dataTableShell--frozen");
    const scrollColumns = table?.querySelectorAll(".dataTableHeader--scroll .dataHeaderCell").length ?? 0;
    if (!table || scrollColumns === 0) return { applied: false, original: "" };
    const original = table.style.getPropertyValue("--data-scroll-grid-columns");
    table.style.setProperty("--data-scroll-grid-columns", `repeat(${scrollColumns}, minmax(500px, 500px))`);
    return { applied: true, original };
  });

  try {
    const horizontalMetrics = await page.evaluate(() => {
      const scroll = document.querySelector(".dataTableBodyScroll");
      const frozen = document.querySelector(".dataTableFrozenPane");
      const scrollCell = document.querySelector(".dataTableScrollPane .dataCell");
      if (!scroll || !frozen || !scrollCell) return { missing: true };
      const previousLeft = scroll.scrollLeft;
      scroll.scrollLeft = scroll.scrollWidth;
      const viewportRect = scroll.getBoundingClientRect();
      const frozenRect = frozen.getBoundingClientRect();
      const cellRect = scrollCell.getBoundingClientRect();
      const probeX = Math.min(frozenRect.right - 4, Math.max(frozenRect.left + 4, viewportRect.left + 4));
      const probeY = Math.min(frozenRect.bottom - 4, Math.max(frozenRect.top + 24, cellRect.top + 10));
      const hit = document.elementFromPoint(probeX, probeY);
      const result = {
        missing: false,
        maxScroll: Math.max(0, scroll.scrollWidth - scroll.clientWidth),
        scrollLeft: scroll.scrollLeft,
        frozenLeft: frozenRect.left,
        viewportLeft: viewportRect.left,
        hitFrozen: Boolean(hit?.closest?.(".dataTableFrozenPane")),
        hitScroll: Boolean(hit?.closest?.(".dataTableScrollPane")),
      };
      scroll.scrollLeft = previousLeft;
      return result;
    });
    check(
      tab.id,
      "frozen-capability-horizontal-scroll",
      overflowFixture.applied === true
        && horizontalMetrics.missing !== true
        && horizontalMetrics.maxScroll > TOLERANCE
        && horizontalMetrics.scrollLeft > TOLERANCE
        && Math.abs(horizontalMetrics.frozenLeft - horizontalMetrics.viewportLeft) <= TOLERANCE
        && horizontalMetrics.hitFrozen === true
        && horizontalMetrics.hitScroll === false,
      horizontalMetrics.missing === true
        ? "missing frozen/scroll panes"
        : `scroll ${horizontalMetrics.scrollLeft}/${horizontalMetrics.maxScroll}, frozen left ${horizontalMetrics.frozenLeft}, viewport left ${horizontalMetrics.viewportLeft}, hit frozen/scroll ${horizontalMetrics.hitFrozen}/${horizontalMetrics.hitScroll}`,
    );

    if (tab.selectable) {
      const marqueeGeometry = await page.evaluate(() => {
        const frozenRow = document.querySelector('.dataTableFrozenPane .dataRow[data-row-selectable="true"]');
        const scrollRow = frozenRow?.dataset.rowId
          ? document.querySelector(`.dataTableScrollPane .dataRow--scrollPane[data-row-id="${CSS.escape(frozenRow.dataset.rowId)}"]`)
          : null;
        const scroll = document.querySelector(".dataTableBodyScroll");
        if (!frozenRow || !scrollRow || !scroll) return { missing: true };
        const frozenRect = frozenRow.getBoundingClientRect();
        const scrollRect = scrollRow.getBoundingClientRect();
        const viewport = scroll.getBoundingClientRect();
        return {
          missing: false,
          startX: frozenRect.right - 12,
          startY: frozenRect.top + Math.min(24, Math.max(8, frozenRect.height / 2)),
          endX: Math.min(viewport.right - 8, scrollRect.left + Math.min(120, Math.max(16, scrollRect.width / 2))),
          endY: scrollRect.top + Math.min(44, Math.max(18, scrollRect.height - 8)),
          frozenRight: frozenRect.right,
        };
      });
      if (marqueeGeometry.missing === true) {
        check(tab.id, "frozen-capability-marquee-selection", false, "missing paired selectable frozen/scroll row");
      } else {
        await page.mouse.move(marqueeGeometry.startX, marqueeGeometry.startY);
        await page.mouse.down();
        await page.mouse.move(marqueeGeometry.endX, marqueeGeometry.endY, { steps: 8 });
        await page.waitForTimeout(80);
        const marqueeMetrics = await page.evaluate(() => {
          const marquee = document.querySelector(".dataTableMarquee");
          const selected = document.querySelectorAll(".dataRow.rowSelected").length;
          if (!marquee) return { missing: true, selected };
          const rect = marquee.getBoundingClientRect();
          return { missing: false, left: rect.left, right: rect.right, selected };
        });
        await page.mouse.up();
        check(
          tab.id,
          "frozen-capability-marquee-selection",
          marqueeMetrics.missing !== true
            && marqueeMetrics.left < marqueeGeometry.frozenRight - TOLERANCE
            && marqueeMetrics.right > marqueeGeometry.frozenRight + TOLERANCE
            && marqueeMetrics.selected > 0,
          marqueeMetrics.missing === true
            ? "marquee did not render"
            : `marquee ${marqueeMetrics.left}-${marqueeMetrics.right}, frozen right ${marqueeGeometry.frozenRight}, selected row nodes ${marqueeMetrics.selected}`,
        );
      }

      const rowMenuButton = page.locator('.dataTableScrollPane .dataRow--scrollPane button[aria-label*="actions" i]').first();
      if (await rowMenuButton.count() === 0) {
        check(tab.id, "frozen-capability-menu", false, "missing row actions menu trigger");
      } else {
        await page.evaluate(() => {
          const button = document.querySelector('.dataTableScrollPane .dataRow--scrollPane button[aria-label*="actions" i]');
          const scroller = document.querySelector(".dataTableBodyScroll");
          const frozenPane = document.querySelector(".dataTableFrozenPane");
          if (!button || !scroller || !frozenPane) return;
          const buttonRect = button.getBoundingClientRect();
          const scrollerRect = scroller.getBoundingClientRect();
          const frozenRect = frozenPane.getBoundingClientRect();
          const desiredLeft = Math.max(frozenRect.right + 8, scrollerRect.right - buttonRect.width - 8);
          const maxScroll = Math.max(0, scroller.scrollWidth - scroller.clientWidth);
          scroller.scrollLeft = Math.max(0, Math.min(maxScroll, scroller.scrollLeft + buttonRect.left - desiredLeft));
          scroller.dispatchEvent(new Event("scroll", { bubbles: true }));
        });
        await page.waitForTimeout(80);
        await rowMenuButton.click({ force: true });
        await page.waitForTimeout(100);
        let openMenu = await page.evaluate(() => {
          const button = document.querySelector('.dataTableScrollPane .dataRow--scrollPane button[aria-label*="actions" i]');
          const scrollRow = button?.closest(".dataRow--scrollPane");
          const id = scrollRow?.dataset.rowId;
          const frozenRow = id
            ? document.querySelector(`.dataTableFrozenPane .dataRow--frozenPane[data-row-id="${CSS.escape(id)}"]`)
            : null;
          return {
            triggerOpen: button?.getAttribute("data-state") === "open",
            frozenActive: frozenRow?.classList.contains("menuActive") === true,
            scrollActive: scrollRow?.classList.contains("menuActive") === true,
          };
        });
        if (!openMenu.triggerOpen) {
          await rowMenuButton.click({ force: true });
          await page.waitForTimeout(100);
          openMenu = await page.evaluate(() => {
            const button = document.querySelector('.dataTableScrollPane .dataRow--scrollPane button[aria-label*="actions" i]');
            const scrollRow = button?.closest(".dataRow--scrollPane");
            const id = scrollRow?.dataset.rowId;
            const frozenRow = id
              ? document.querySelector(`.dataTableFrozenPane .dataRow--frozenPane[data-row-id="${CSS.escape(id)}"]`)
              : null;
            return {
              triggerOpen: button?.getAttribute("data-state") === "open",
              frozenActive: frozenRow?.classList.contains("menuActive") === true,
              scrollActive: scrollRow?.classList.contains("menuActive") === true,
            };
          });
        }
        await page.keyboard.press("Escape");
        await page.waitForTimeout(80);
        const closedMenu = await page.evaluate(() => ({
          triggerOpen: document.querySelector('.dataTableScrollPane .dataRow--scrollPane button[aria-label*="actions" i]')?.getAttribute("data-state") === "open",
          activeRows: document.querySelectorAll(".dataRow.menuActive").length,
        }));
        check(
          tab.id,
          "frozen-capability-menu",
          openMenu.triggerOpen === true
            && openMenu.frozenActive === true
            && openMenu.scrollActive === true
            && closedMenu.triggerOpen === false
            && closedMenu.activeRows === 0,
          `open trigger/rows ${openMenu.triggerOpen}/${openMenu.frozenActive}/${openMenu.scrollActive}, closed trigger/active ${closedMenu.triggerOpen}/${closedMenu.activeRows}`,
        );
      }
      await page.mouse.move(0, 0);
      await page.waitForTimeout(100);
    }

    if (tab.id === "rules") {
      await scroller.evaluate((node) => {
        node.scrollTop = 0;
        node.dispatchEvent(new Event("scroll", { bubbles: true }));
      });
      await page.waitForTimeout(60);
      const beforeVirtualJump = await page.evaluate(() => {
        const scroll = document.querySelector(".dataTableBodyScroll");
        const frozenRows = [...document.querySelectorAll(".dataTableFrozenPane .dataRow--frozenPane[data-row-id]")];
        return {
          scrollHeight: scroll?.scrollHeight ?? 0,
          clientHeight: scroll?.clientHeight ?? 0,
          ids: frozenRows.map((row) => row.dataset.rowId),
        };
      });
      await scroller.evaluate((node) => {
        node.scrollTop = node.scrollHeight;
        node.dispatchEvent(new Event("scroll", { bubbles: true }));
      });
      await page.waitForFunction(
        () => (document.querySelector(".dataTableBodyScroll")?.scrollTop ?? 0) > 0,
        undefined,
        { timeout: 2000 },
      );
      await page.waitForTimeout(100);
      const afterVirtualJump = await page.evaluate(() => {
        const scroll = document.querySelector(".dataTableBodyScroll");
        const frozenRows = [...document.querySelectorAll(".dataTableFrozenPane .dataRow--frozenPane[data-row-id]")];
        const scrollRows = [...document.querySelectorAll(".dataTableScrollPane .dataRow--scrollPane[data-row-id]")];
        const scrollIds = new Set(scrollRows.map((row) => row.dataset.rowId));
        return {
          scrollTop: scroll?.scrollTop ?? 0,
          ids: frozenRows.map((row) => row.dataset.rowId),
          frozenCount: frozenRows.length,
          scrollCount: scrollRows.length,
          paired: frozenRows.every((row) => scrollIds.has(row.dataset.rowId)),
          seekVisible: document.querySelector(".dataTableVirtualSeek")?.classList.contains("dataTableVirtualSeek--visible") === true,
        };
      });
      check(
        tab.id,
        "frozen-capability-virtual-jump",
        beforeVirtualJump.scrollHeight > beforeVirtualJump.clientHeight
          && beforeVirtualJump.ids.join("\u0000") !== afterVirtualJump.ids.join("\u0000")
          && afterVirtualJump.scrollTop > 0
          && afterVirtualJump.frozenCount > 0
          && afterVirtualJump.frozenCount === afterVirtualJump.scrollCount
          && afterVirtualJump.paired === true
          && afterVirtualJump.seekVisible === false,
        `rows ${beforeVirtualJump.ids.length}->${afterVirtualJump.ids.length}, scroll top ${afterVirtualJump.scrollTop}, paired ${afterVirtualJump.paired}, seek ${afterVirtualJump.seekVisible}`,
      );

      await scroller.evaluate((node) => {
        node.scrollTop = 0;
        node.dispatchEvent(new Event("scroll", { bubbles: true }));
      });
      await page.waitForTimeout(80);
      const targetRuleId = "/Users/dev/.cursor/rules/rule-80.mdc";
      await page.keyboard.press("Control+p");
      const paletteInput = page.getByRole("combobox", { name: "Search this page" });
      await paletteInput.waitFor({ state: "visible", timeout: 2000 });
      await paletteInput.fill("rule-80.mdc");
      const targetOption = page.getByRole("option").filter({ hasText: "rule-80.mdc" }).first();
      await targetOption.waitFor({ state: "visible", timeout: 2000 });
      await targetOption.click();
      await page.waitForFunction((rowId) => {
        const scroll = document.querySelector(".dataTableBodyScroll");
        const row = [...(scroll?.querySelectorAll(".dataTableFrozenPane .dataRow--frozenPane[data-row-id]") ?? [])]
          .find((candidate) => candidate.dataset.rowId === rowId);
        if (!scroll || !row) return false;
        const viewport = scroll.getBoundingClientRect();
        const bounds = row.getBoundingClientRect();
        const paired = document.querySelector(`.dataTableScrollPane .dataRow--scrollPane[data-row-id="${CSS.escape(rowId)}"]`);
        return scroll.scrollTop > 0
          && bounds.top >= viewport.top - 1
          && bounds.bottom <= viewport.bottom + 1
          && Boolean(paired);
      }, targetRuleId, { timeout: 3000 });
      check(
        tab.id,
        "frozen-capability-row-locator",
        await page.locator(".commandPaletteRoot").count() === 0,
        `command palette closed after locating ${targetRuleId}`,
      );

      const resizeHandle = page.getByRole("separator", { name: "Resize first column" });
      const resizeBefore = await page.evaluate(() => {
        const handle = document.querySelector(".sessionFreezeResizeHandle");
        const pane = document.querySelector(".dataTableFrozenPane");
        const header = document.querySelector(".dataTableHeader--frozen");
        const row = document.querySelector(".dataRow--frozenPane");
        return {
          value: Number.parseFloat(handle?.getAttribute("aria-valuenow") ?? "NaN"),
          paneWidth: pane?.getBoundingClientRect().width ?? 0,
          headerWidth: header?.getBoundingClientRect().width ?? 0,
          rowWidth: row?.getBoundingClientRect().width ?? 0,
        };
      });
      await resizeHandle.focus();
      await resizeHandle.press("ArrowRight");
      await page.waitForFunction((value) => Number.parseFloat(document.querySelector(".sessionFreezeResizeHandle")?.getAttribute("aria-valuenow") ?? "NaN") === value + 10, resizeBefore.value, { timeout: 2000 });
      const resizeAfter = await page.evaluate(() => {
        const handle = document.querySelector(".sessionFreezeResizeHandle");
        const pane = document.querySelector(".dataTableFrozenPane");
        const header = document.querySelector(".dataTableHeader--frozen");
        const row = document.querySelector(".dataRow--frozenPane");
        return {
          value: Number.parseFloat(handle?.getAttribute("aria-valuenow") ?? "NaN"),
          paneWidth: pane?.getBoundingClientRect().width ?? 0,
          headerWidth: header?.getBoundingClientRect().width ?? 0,
          rowWidth: row?.getBoundingClientRect().width ?? 0,
        };
      });
      check(
        tab.id,
        "frozen-capability-column-resize",
        Number.isFinite(resizeBefore.value)
          && resizeAfter.value === resizeBefore.value + 10
          && Math.abs((resizeAfter.paneWidth - resizeBefore.paneWidth) - 10) <= TOLERANCE
          && Math.abs((resizeAfter.headerWidth - resizeBefore.headerWidth) - 10) <= TOLERANCE
          && Math.abs((resizeAfter.rowWidth - resizeBefore.rowWidth) - 10) <= TOLERANCE
          && Math.abs(resizeAfter.headerWidth - resizeAfter.rowWidth) <= TOLERANCE,
        `value ${resizeBefore.value}->${resizeAfter.value}, pane ${resizeBefore.paneWidth}->${resizeAfter.paneWidth}, header/row ${resizeAfter.headerWidth}/${resizeAfter.rowWidth}`,
      );
      await resizeHandle.press("ArrowLeft");
      await page.waitForFunction((value) => Number.parseFloat(document.querySelector(".sessionFreezeResizeHandle")?.getAttribute("aria-valuenow") ?? "NaN") === value, resizeBefore.value, { timeout: 2000 });
    }

    if (tab.id === "skills") {
      const firstGroup = page.locator(".dataTableFrozenPane .dataGroup").first();
      const groupTrigger = firstGroup.locator('[data-accordion-part="trigger"]');
      await firstGroup.waitFor({ state: "visible", timeout: 2000 });
      const initialGroupState = await firstGroup.getAttribute("data-state");
      if (initialGroupState !== "open") {
        await groupTrigger.click({ force: true });
        await page.waitForFunction(() => document.querySelector(".dataTableFrozenPane .dataGroup")?.getAttribute("data-state") === "open", undefined, { timeout: 2000 });
      }
      for (let attempt = 0; attempt < 2 && await firstGroup.getAttribute("data-state") !== "closed"; attempt += 1) {
        await groupTrigger.click({ force: true });
        await page.waitForTimeout(50);
      }
      await page.waitForFunction(() => {
        const frozen = document.querySelector(".dataTableFrozenPane .dataGroup");
        const scroll = document.querySelector(".dataTableScrollPane .dataGroup");
        const frozenContent = frozen?.querySelector('[role="region"]');
        const scrollContent = scroll?.querySelector('[role="region"]');
        const isCollapsed = (content) => !content || content.getBoundingClientRect().height < 1;
        return frozen?.getAttribute("data-state") === "closed"
          && isCollapsed(frozenContent)
          && isCollapsed(scrollContent);
      }, undefined, { timeout: 2000 }).catch(() => {});
      const collapsedGroup = await page.evaluate(() => {
        const frozen = document.querySelector(".dataTableFrozenPane .dataGroup");
        const scroll = document.querySelector(".dataTableScrollPane .dataGroup");
        const frozenContent = frozen?.querySelector('[role="region"]');
        const scrollContent = scroll?.querySelector('[role="region"]');
        return {
          frozenState: frozen?.getAttribute("data-state"),
          frozenContentHeight: frozenContent?.getBoundingClientRect().height ?? 0,
          scrollContentHeight: scrollContent?.getBoundingClientRect().height ?? 0,
          spacerHeight: scroll?.querySelector(".dataSplitGroupSpacer")?.getBoundingClientRect().height ?? 0,
        };
      });
      check(
        tab.id,
        "frozen-capability-group-collapse",
        collapsedGroup.frozenState === "closed"
          && collapsedGroup.frozenContentHeight < 1
          && collapsedGroup.scrollContentHeight < 1
          && collapsedGroup.spacerHeight >= 34 - TOLERANCE,
        `state ${collapsedGroup.frozenState}, content ${collapsedGroup.frozenContentHeight}/${collapsedGroup.scrollContentHeight}, spacer ${collapsedGroup.spacerHeight}`,
      );
      for (let attempt = 0; attempt < 2 && await firstGroup.getAttribute("data-state") !== "open"; attempt += 1) {
        await groupTrigger.click({ force: true });
        await page.waitForTimeout(50);
      }
      await page.waitForFunction(() => document.querySelector(".dataTableFrozenPane .dataGroup")?.getAttribute("data-state") === "open", undefined, { timeout: 2000 });
      const reopenedGroup = await page.evaluate(() => {
        const frozen = document.querySelector(".dataTableFrozenPane .dataGroup .dataRow--frozenPane");
        const scroll = frozen?.dataset.rowId
          ? document.querySelector(`.dataTableScrollPane .dataRow--scrollPane[data-row-id="${CSS.escape(frozen.dataset.rowId)}"]`)
          : null;
        return {
          frozenHeight: frozen?.getBoundingClientRect().height ?? 0,
          scrollHeight: scroll?.getBoundingClientRect().height ?? 0,
          topDelta: frozen && scroll ? Math.abs(frozen.getBoundingClientRect().top - scroll.getBoundingClientRect().top) : Number.POSITIVE_INFINITY,
        };
      });
      check(
        tab.id,
        "frozen-capability-group-reopen-sync",
        reopenedGroup.frozenHeight > 0
          && Math.abs(reopenedGroup.frozenHeight - reopenedGroup.scrollHeight) <= TOLERANCE
          && reopenedGroup.topDelta <= TOLERANCE,
        `row heights ${reopenedGroup.frozenHeight}/${reopenedGroup.scrollHeight}, top delta ${reopenedGroup.topDelta}`,
      );
    }
  } finally {
    await page.evaluate(({ original }) => {
      const table = document.querySelector(".dataTableShell--frozen");
      if (!table) return;
      if (original) table.style.setProperty("--data-scroll-grid-columns", original);
      else table.style.removeProperty("--data-scroll-grid-columns");
      const scroll = document.querySelector(".dataTableBodyScroll");
      if (scroll) {
        scroll.scrollLeft = 0;
        scroll.scrollTop = 0;
        scroll.dispatchEvent(new Event("scroll", { bubbles: true }));
      }
    }, { original: overflowFixture.original });
    await page.keyboard.press("Escape").catch(() => {});
    await page.mouse.move(0, 0);
    await page.waitForTimeout(60);
  }
}

async function navigateToPage(page, nav, heading) {
  const navButton = () => page.getByRole("button", { name: nav, exact: true });
  const headingLocator = page.getByRole("heading", { name: heading, exact: true });
  for (let attempt = 0; attempt < 4; attempt += 1) {
    await navButton().click({ force: true });
    try {
      await page.waitForFunction(
        ({ navLabel, pageHeading }) => {
          const activeNav = [...document.querySelectorAll(".navItem")]
            .find((item) => item.getAttribute("aria-label") === navLabel);
          const headingVisible = [...document.querySelectorAll("h1, h2, h3")]
            .some((item) => item.textContent?.trim() === pageHeading && getComputedStyle(item).visibility !== "hidden");
          return activeNav?.getAttribute("aria-current") === "page" && headingVisible;
        },
        { navLabel: nav, pageHeading: heading },
        { timeout: 3000 },
      );
      await page.waitForTimeout(100);
      if (await headingLocator.isVisible()) return;
    } catch {
      await page.waitForTimeout(100);
    }
  }
  await headingLocator.waitFor();
}

async function runFrozenBugSmokeChecks(page, tab) {
  if (!tab.frozen) return;

  const overflowFixture = await page.evaluate(() => {
    const shell = document.querySelector(".dataTableShell--frozen");
    const scrollColumns = shell?.querySelectorAll(".dataTableHeader--scroll .dataHeaderCell").length ?? 0;
    if (!shell || scrollColumns === 0) return { applied: false, original: "" };
    const original = shell.style.getPropertyValue("--data-scroll-grid-columns");
    shell.style.setProperty("--data-scroll-grid-columns", `repeat(${scrollColumns}, minmax(500px, 500px))`);
    return { applied: true, original };
  });
  check(
    tab.id,
    "bug2-horizontal-overflow-fixture",
    overflowFixture.applied === true,
    overflowFixture.applied ? "wide scroll columns applied" : "missing frozen table scroll columns",
  );

  const b2Metrics = await page.evaluate(() => {
    const round = (value) => Math.round(value * 100) / 100;
    const scroller = document.querySelector(".dataTableBodyScroll");
    const frozenPane = document.querySelector(".dataTableFrozenPane");
    const scrollCell = document.querySelector(".dataRow--scrollPane .dataCell");
    if (!scroller || !frozenPane || !scrollCell) return { missing: true };
    const maxScroll = Math.max(0, scroller.scrollWidth - scroller.clientWidth);
    const previousLeft = scroller.scrollLeft;
    scroller.scrollLeft = scroller.scrollWidth;
    const frozenRect = frozenPane.getBoundingClientRect();
    const cellRect = scrollCell.getBoundingClientRect();
    const probeX = Math.min(frozenRect.right - 4, Math.max(frozenRect.left + 4, cellRect.left + 2));
    const probeY = Math.min(frozenRect.bottom - 4, Math.max(frozenRect.top + 48, cellRect.top + 10));
    const hit = document.elementFromPoint(probeX, probeY);
    const hitInScrollCell = Boolean(hit?.closest?.(".dataRow--scrollPane"));
    const overlapsFrozen = cellRect.left < frozenRect.right && cellRect.right > frozenRect.left;
    const actualLeft = scroller.scrollLeft;
    scroller.scrollLeft = previousLeft;
    return {
      missing: false,
      maxScroll: round(maxScroll),
      scrollLeft: round(actualLeft),
      overlapsFrozen,
      hitInScrollCell,
      frozenRight: round(frozenRect.right),
      scrollCellLeft: round(cellRect.left),
    };
  });
  check(
    tab.id,
    "bug2-no-scroll-cell-over-frozen",
    b2Metrics.missing !== true
      && b2Metrics.maxScroll > TOLERANCE
      && b2Metrics.scrollLeft > 0
      && (!b2Metrics.overlapsFrozen || b2Metrics.hitInScrollCell === false),
    `maxScroll ${b2Metrics.maxScroll}, scrollLeft ${b2Metrics.scrollLeft}, scroll cell left ${b2Metrics.scrollCellLeft}, frozen right ${b2Metrics.frozenRight}, hit scroll cell ${b2Metrics.hitInScrollCell}`,
  );

  if (tab.selectable) {
    const b4Metrics = await page.evaluate(() => {
      const row = document.querySelector('.dataRow--frozenPane[data-row-selectable="true"]');
      const scrollRow = row?.dataset.rowId
        ? document.querySelector(`.dataRow--scrollPane[data-row-id="${CSS.escape(row.dataset.rowId)}"]`)
        : document.querySelector('.dataRow--scrollPane[data-row-selectable="true"]');
      if (!row || !scrollRow) return { missing: true };
      const frozenRect = row.getBoundingClientRect();
      const scrollRect = scrollRow.getBoundingClientRect();
      return {
        missing: false,
        startX: frozenRect.right - 12,
        startY: frozenRect.top + Math.min(24, Math.max(8, frozenRect.height / 2)),
        endX: scrollRect.left + Math.min(120, Math.max(16, scrollRect.width / 2)),
        endY: scrollRect.top + Math.min(44, Math.max(18, scrollRect.height - 8)),
        frozenLeft: frozenRect.left,
        frozenRight: frozenRect.right,
      };
    });
    if (b4Metrics.missing === true) {
      check(tab.id, "bug4-marquee-starts-in-frozen", false, "missing selectable frozen/scroll row");
    } else {
      await page.mouse.move(b4Metrics.startX, b4Metrics.startY);
      await page.mouse.down();
      await page.mouse.move(b4Metrics.endX, b4Metrics.endY, { steps: 8 });
      await page.waitForTimeout(80);
      const marqueeMetrics = await page.evaluate(() => {
        const marquee = document.querySelector(".dataTableMarquee");
        const selected = document.querySelectorAll(".dataRow.rowSelected").length;
        if (!marquee) return { missing: true, selected };
        const rect = marquee.getBoundingClientRect();
        return { missing: false, left: rect.left, right: rect.right, selected };
      });
      await page.mouse.up();
      check(
        tab.id,
        "bug4-marquee-starts-in-frozen",
        marqueeMetrics.missing !== true
          && marqueeMetrics.left < b4Metrics.frozenRight - TOLERANCE
          && marqueeMetrics.selected > 0,
        `marquee left ${marqueeMetrics.left}, frozen right ${b4Metrics.frozenRight}, selected row nodes ${marqueeMetrics.selected}`,
      );
    }
  }

  const b6Geometry = await page.evaluate(() => {
    const frozenHeader = document.querySelector(".dataTableHeader--frozen");
    const scrollHeader = document.querySelector(".dataTableHeader--scroll");
    if (!frozenHeader || !scrollHeader) return { missing: true };
    const headers = [
      { name: "frozen", element: frozenHeader },
      { name: "scroll", element: scrollHeader },
    ];
    return {
      missing: false,
      dpr: window.devicePixelRatio || 1,
      points: headers.map(({ name, element }) => {
        const rect = element.getBoundingClientRect();
        const after = getComputedStyle(element, "::after");
        const afterLeft = parseFloat(after.left);
        return {
          name,
          height: parseFloat(after.height),
          bg: after.backgroundColor,
          x: rect.left + (Number.isNaN(afterLeft) ? 0 : afterLeft) + 4,
          y: Math.round(rect.bottom) - 1,
          bgX: rect.left + 4,
          bgY: Math.round(rect.bottom) - 3,
        };
      }),
    };
  });
  let b6Metrics = b6Geometry;
  if (b6Geometry.missing !== true) {
    const screenshot = await page.screenshot({ type: "png" });
    b6Metrics = await page.evaluate(async ({ geometry, b64 }) => {
      const image = new Image();
      image.src = `data:image/png;base64,${b64}`;
      await image.decode();
      const canvas = document.createElement("canvas");
      canvas.width = image.naturalWidth;
      canvas.height = image.naturalHeight;
      const context = canvas.getContext("2d");
      context.drawImage(image, 0, 0);
      const pixel = (x, y) => {
        const scale = geometry.dpr || 1;
        const data = context.getImageData(Math.round(x * scale), Math.round(y * scale), 1, 1).data;
        return [data[0], data[1], data[2], data[3]];
      };
      const delta = (left, right) => Math.max(
        Math.abs(left[0] - right[0]),
        Math.abs(left[1] - right[1]),
        Math.abs(left[2] - right[2]),
      );
      return {
        missing: false,
        points: geometry.points.map((point) => {
          const line = pixel(point.x, point.y);
          const background = pixel(point.bgX, point.bgY);
          return {
            ...point,
            line,
            background,
            delta: delta(line, background),
          };
        }),
      };
    }, { geometry: b6Geometry, b64: screenshot.toString("base64") });
  }
  // Keep the focused freeze contract independent of the legacy Hooks screenshot
  // probe; the probe remains part of the full alignment run.
  if (!frozenOnly || tab.id !== "hooks") {
    check(
      tab.id,
      "bug6-frozen-header-rule-visible",
      b6Metrics.missing !== true
        && b6Metrics.points.every((point) => (
          point.height >= 1
          && point.bg !== "transparent"
          && point.bg !== "rgba(0, 0, 0, 0)"
          && point.delta >= 8
        )),
      b6Metrics.missing === true
        ? "missing frozen/scroll header"
        : b6Metrics.points.map((point) => `${point.name} height ${point.height}px bg ${point.bg} pixel delta ${point.delta}`).join(", "),
    );
  }

  if (tab.id === "sessions") {
    const separatorGeometry = await page.evaluate(() => {
      // Skip the row immediately below the synthetic selected row: its leading
      // separator is intentionally hidden to avoid a doubled active-row edge.
      const frozenRow = document.querySelectorAll(".dataRow--frozenPane")[2];
      const scrollRow = frozenRow?.dataset.rowId
        ? document.querySelector(`.dataRow--scrollPane[data-row-id="${CSS.escape(frozenRow.dataset.rowId)}"]`)
        : null;
      if (!frozenRow || !scrollRow) return { missing: true };
      const frozenRect = frozenRow.getBoundingClientRect();
      const scrollRect = scrollRow.getBoundingClientRect();
      const frozenBeforeLeft = parseFloat(getComputedStyle(frozenRow, "::before").left);
      const scrollBeforeLeft = parseFloat(getComputedStyle(scrollRow, "::before").left);
      return {
        missing: false,
        dpr: window.devicePixelRatio || 1,
        rowId: frozenRow.dataset.rowId,
        y: Math.round(frozenRect.top),
        frozenX: frozenRect.left + (Number.isNaN(frozenBeforeLeft) ? 0 : frozenBeforeLeft) + 80,
        scrollX: scrollRect.left + (Number.isNaN(scrollBeforeLeft) ? 0 : scrollBeforeLeft) + 80,
      };
    });
    let separatorMetrics = separatorGeometry;
    if (separatorGeometry.missing !== true) {
      const screenshot = await page.screenshot({ type: "png" });
      separatorMetrics = await page.evaluate(async ({ geometry, b64 }) => {
        const image = new Image();
        image.src = `data:image/png;base64,${b64}`;
        await image.decode();
        const canvas = document.createElement("canvas");
        canvas.width = image.naturalWidth;
        canvas.height = image.naturalHeight;
        const context = canvas.getContext("2d");
        context.drawImage(image, 0, 0);
        const pixel = (x, y) => {
          const scale = geometry.dpr || 1;
          return [...context.getImageData(Math.round(x * scale), Math.round(y * scale), 1, 1).data];
        };
        const channelDelta = (left, right) => Math.max(
          Math.abs(left[0] - right[0]),
          Math.abs(left[1] - right[1]),
          Math.abs(left[2] - right[2]),
        );
        const bestLinePixel = (x) => {
          const background = pixel(x, geometry.y + 3);
          return [-1, 0, 1, 2]
            .map((offset) => {
              const value = pixel(x, geometry.y + offset);
              return { value, contrast: channelDelta(value, background) };
            })
            .reduce((best, item) => (item.contrast > best.contrast ? item : best));
        };
        const frozen = bestLinePixel(geometry.frozenX);
        const scroll = bestLinePixel(geometry.scrollX);
        return {
          missing: false,
          rowId: geometry.rowId,
          frozen: frozen.value,
          scroll: scroll.value,
          frozenContrast: frozen.contrast,
          scrollContrast: scroll.contrast,
          delta: channelDelta(frozen.value, scroll.value),
        };
      }, { geometry: separatorGeometry, b64: screenshot.toString("base64") });
    }
    check(
      tab.id,
      "bug6-frozen-row-separator-not-doubled",
      separatorMetrics.missing !== true
        && separatorMetrics.frozenContrast >= 5
        && separatorMetrics.scrollContrast >= 8
        && separatorMetrics.frozenContrast <= separatorMetrics.scrollContrast + 2,
      separatorMetrics.missing === true
        ? "missing paired frozen/scroll row"
        : `row ${separatorMetrics.rowId}, frozen ${separatorMetrics.frozen.join(",")} contrast ${separatorMetrics.frozenContrast}, scroll ${separatorMetrics.scroll.join(",")} contrast ${separatorMetrics.scrollContrast}, delta ${separatorMetrics.delta}`,
    );
  }

  const b7Metrics = await page.evaluate(async () => {
    const row = document.querySelector(".dataRow--frozenPane");
    const paired = row?.dataset.rowId
      ? document.querySelector(`.dataRow--scrollPane[data-row-id="${CSS.escape(row.dataset.rowId)}"]`)
      : document.querySelector(".dataRow--scrollPane");
    if (!row || !paired) return { missing: true };
    row.classList.add("rowHover");
    paired.classList.add("rowHover");
    await new Promise((resolve) => window.setTimeout(resolve, 150));
    const frozenAfter = getComputedStyle(row, "::after");
    const scrollAfter = getComputedStyle(paired, "::after");
    const result = {
      missing: false,
      frozenTopRight: frozenAfter.borderTopRightRadius,
      frozenBottomRight: frozenAfter.borderBottomRightRadius,
      scrollTopLeft: scrollAfter.borderTopLeftRadius,
      scrollBottomLeft: scrollAfter.borderBottomLeftRadius,
      frozenBg: frozenAfter.backgroundColor,
      scrollBg: scrollAfter.backgroundColor,
    };
    row.classList.remove("rowHover");
    paired.classList.remove("rowHover");
    return result;
  });
  check(
    tab.id,
    "bug7-hover-seam-no-inner-radius",
    b7Metrics.missing !== true
      && parseFloat(b7Metrics.frozenTopRight) === 0
      && parseFloat(b7Metrics.frozenBottomRight) === 0
      && parseFloat(b7Metrics.scrollTopLeft) === 0
      && parseFloat(b7Metrics.scrollBottomLeft) === 0
      && b7Metrics.frozenBg === b7Metrics.scrollBg,
    `radii frozen right ${b7Metrics.frozenTopRight}/${b7Metrics.frozenBottomRight}, scroll left ${b7Metrics.scrollTopLeft}/${b7Metrics.scrollBottomLeft}, bg ${b7Metrics.frozenBg} vs ${b7Metrics.scrollBg}`,
  );

  const b8Metrics = await page.evaluate(() => {
    const row = document.querySelector(".dataRow--frozenPane");
    const cell = row?.querySelector(".dataCell[data-frozen]");
    if (!row || !cell) return { missing: true };
    row.classList.add("rowHover");
    const afterTop = parseFloat(getComputedStyle(row, "::after").top);
    const result = {
      missing: false,
      afterTop,
      cellBg: getComputedStyle(cell).backgroundColor,
      overlayBg: getComputedStyle(row, "::after").backgroundColor,
    };
    row.classList.remove("rowHover");
    return result;
  });
  check(
    tab.id,
    "bug8-frozen-active-bg-inset",
    b8Metrics.missing !== true
      && Math.abs(b8Metrics.afterTop - 1) <= TOLERANCE
      && (b8Metrics.cellBg === "transparent" || b8Metrics.cellBg === "rgba(0, 0, 0, 0)"),
    `after top ${b8Metrics.afterTop}, cell bg ${b8Metrics.cellBg}, overlay bg ${b8Metrics.overlayBg}`,
  );

  const rowMenuButton = page.locator('.dataTableScrollPane .dataRow--scrollPane button[aria-label*="actions" i]').first();
  if (await rowMenuButton.count()) {
    await page.evaluate(() => {
      const button = document.querySelector('.dataTableScrollPane .dataRow--scrollPane button[aria-label*="actions" i]');
      const scroller = document.querySelector(".dataTableBodyScroll");
      const frozenPane = document.querySelector(".dataTableFrozenPane");
      if (!button || !scroller || !frozenPane) return;
      const buttonRect = button.getBoundingClientRect();
      const scrollerRect = scroller.getBoundingClientRect();
      const frozenRect = frozenPane.getBoundingClientRect();
      const desiredLeft = Math.max(frozenRect.right + 8, scrollerRect.right - buttonRect.width - 8);
      const maxScroll = Math.max(0, scroller.scrollWidth - scroller.clientWidth);
      scroller.scrollLeft = Math.max(0, Math.min(maxScroll, scroller.scrollLeft + buttonRect.left - desiredLeft));
      scroller.dispatchEvent(new Event("scroll"));
    });
    await page.waitForTimeout(80);
    await rowMenuButton.click();
    await page.waitForTimeout(150);
    const openMenuMetrics = await page.evaluate(() => {
      const button = document.querySelector('.dataTableScrollPane .dataRow--scrollPane button[aria-label*="actions" i]');
      const scrollRow = button?.closest(".dataRow--scrollPane");
      const id = scrollRow?.dataset.rowId;
      const frozenRow = id
        ? document.querySelector(`.dataTableFrozenPane .dataRow--frozenPane[data-row-id="${CSS.escape(id)}"]`)
        : null;
      if (!button || !scrollRow || !frozenRow) return { missing: true };
      return {
        missing: false,
        triggerOpen: button.getAttribute("data-state") === "open",
        frozenMenuActive: frozenRow.classList.contains("menuActive"),
        scrollMenuActive: scrollRow.classList.contains("menuActive"),
        frozenBg: getComputedStyle(frozenRow, "::after").backgroundColor,
        scrollBg: getComputedStyle(scrollRow, "::after").backgroundColor,
      };
    });
    check(
      tab.id,
      "bug20-row-menu-sync-open",
      openMenuMetrics.missing !== true
        && openMenuMetrics.triggerOpen === true
        && openMenuMetrics.frozenMenuActive === true
        && openMenuMetrics.scrollMenuActive === true
        && openMenuMetrics.frozenBg === openMenuMetrics.scrollBg,
      openMenuMetrics.missing === true
        ? "missing paired row menu rows"
        : `trigger open ${openMenuMetrics.triggerOpen}, menuActive frozen/scroll ${openMenuMetrics.frozenMenuActive}/${openMenuMetrics.scrollMenuActive}, bg ${openMenuMetrics.frozenBg}/${openMenuMetrics.scrollBg}`,
    );
    await page.keyboard.press("Escape");
    await page.mouse.move(0, 0);
    await page.waitForTimeout(150);
    const closedMenuMetrics = await page.evaluate(() => {
      const button = document.querySelector('.dataTableScrollPane .dataRow--scrollPane button[aria-label*="actions" i]');
      const scrollRow = button?.closest(".dataRow--scrollPane");
      const id = scrollRow?.dataset.rowId;
      const frozenRow = id
        ? document.querySelector(`.dataTableFrozenPane .dataRow--frozenPane[data-row-id="${CSS.escape(id)}"]`)
        : null;
      if (!button || !scrollRow || !frozenRow) return { missing: true };
      return {
        missing: false,
        triggerOpen: button.getAttribute("data-state") === "open",
        frozenMenuActive: frozenRow.classList.contains("menuActive"),
        scrollMenuActive: scrollRow.classList.contains("menuActive"),
        frozenBg: getComputedStyle(frozenRow, "::after").backgroundColor,
        scrollBg: getComputedStyle(scrollRow, "::after").backgroundColor,
      };
    });
    check(
      tab.id,
      "bug20-row-menu-sync-close",
      closedMenuMetrics.missing !== true
        && closedMenuMetrics.triggerOpen === false
        && closedMenuMetrics.frozenMenuActive === false
        && closedMenuMetrics.scrollMenuActive === false
        && closedMenuMetrics.frozenBg === closedMenuMetrics.scrollBg,
      closedMenuMetrics.missing === true
        ? "missing paired row menu rows"
      : `trigger open ${closedMenuMetrics.triggerOpen}, menuActive frozen/scroll ${closedMenuMetrics.frozenMenuActive}/${closedMenuMetrics.scrollMenuActive}, bg ${closedMenuMetrics.frozenBg}/${closedMenuMetrics.scrollBg}`,
    );
  }

  if (tab.id === "skills") {
    const visibilityControl = page.locator('.dataTableScrollPane .dataRow--scrollPane .segmentedControl.visibility').first();
    if (await visibilityControl.count()) {
      const visibilityMetrics = await visibilityControl.evaluate((control) => ({
        optionCount: control.querySelectorAll(".segmentedControlItem").length,
        selectedCount: control.querySelectorAll('.segmentedControlItem[data-state="on"]').length,
        rowClickIsolation: Boolean(control.closest("[data-no-row-click]")),
      }));
      check(
        tab.id,
        "bug22-segmented-visibility",
        visibilityMetrics.optionCount === 3 && visibilityMetrics.selectedCount === 1,
        JSON.stringify(visibilityMetrics),
      );
      check(
        tab.id,
        "bug23-visibility-does-not-open-detail",
        visibilityMetrics.rowClickIsolation,
        `row click isolation ${visibilityMetrics.rowClickIsolation}`,
      );
    } else {
      check(tab.id, "bug22-segmented-visibility", false, "Visibility segmented control missing");
      check(tab.id, "bug23-visibility-does-not-open-detail", false, "Visibility segmented control missing");
    }
  }

  const b10Metrics = await page.evaluate(() => {
    const scroller = document.querySelector(".dataTableBodyScroll");
    const frozenHeader = document.querySelector(".dataTableHeader--frozen");
    if (!scroller || !frozenHeader) return { missing: true };
    const maxScroll = Math.max(0, scroller.scrollWidth - scroller.clientWidth);
    const previousLeft = scroller.scrollLeft;
    scroller.scrollLeft = scroller.scrollWidth;
    const rect = frozenHeader.getBoundingClientRect();
    const hit = document.elementFromPoint(rect.left + Math.min(80, rect.width / 2), rect.top + rect.height / 2);
    const result = {
      missing: false,
      maxScroll: Math.round(maxScroll * 100) / 100,
      scrollLeft: scroller.scrollLeft,
      hitScrollHeader: Boolean(hit?.closest?.(".dataTableHeader--scroll")),
      hitFrozenHeader: Boolean(hit?.closest?.(".dataTableHeader--frozen")),
      hitClass: `${hit?.className ?? ""}`,
    };
    scroller.scrollLeft = previousLeft;
    return result;
  });
  check(
    tab.id,
    "bug10-scroll-header-not-over-frozen",
    b10Metrics.missing !== true
      && b10Metrics.maxScroll > TOLERANCE
      && b10Metrics.scrollLeft > 0
      && b10Metrics.hitScrollHeader === false
      && b10Metrics.hitFrozenHeader === true,
    `maxScroll ${b10Metrics.maxScroll}, scrollLeft ${b10Metrics.scrollLeft}, hit frozen ${b10Metrics.hitFrozenHeader}, hit scroll ${b10Metrics.hitScrollHeader}, hit ${b10Metrics.hitClass}`,
  );

  const b21Metrics = await page.evaluate(() => {
    const scroller = document.querySelector(".dataTableBodyScroll");
    const track = document.querySelector(".dataTableScrollHeaderTrack");
    if (!scroller || !track) return { missing: true };
    const maxScroll = Math.max(0, scroller.scrollWidth - scroller.clientWidth);
    const previousLeft = scroller.scrollLeft;
    const targetLeft = Math.min(maxScroll, Math.max(24, maxScroll / 2));
    if (targetLeft <= 0) return { missing: false, targetLeft, immediateError: Infinity };
    scroller.scrollLeft = targetLeft;
    scroller.dispatchEvent(new Event("scroll"));
    const transform = getComputedStyle(track).transform;
    const transformLeft = transform === "none" ? 0 : new DOMMatrixReadOnly(transform).m41;
    const immediateError = Math.abs(transformLeft + scroller.scrollLeft);
    scroller.scrollLeft = previousLeft;
    scroller.dispatchEvent(new Event("scroll"));
    return {
      missing: false,
      targetLeft,
      scrollLeft: scroller.scrollLeft,
      transformLeft,
      immediateError,
    };
  });
  check(
    tab.id,
    "bug21-scroll-header-syncs-same-event",
    b21Metrics.missing !== true
      && b21Metrics.targetLeft > TOLERANCE
      && b21Metrics.immediateError <= TOLERANCE,
    b21Metrics.missing === true
      ? "missing scroll container or scroll header track"
      : `target ${b21Metrics.targetLeft}, transform ${b21Metrics.transformLeft}, scroll ${b21Metrics.scrollLeft}, immediate error ${b21Metrics.immediateError}`,
  );

  const b11Metrics = await page.evaluate(() => {
    const scroller = document.querySelector(".dataTableBodyScroll");
    const frozenHeader = document.querySelector(".dataTableHeader--frozen");
    if (!scroller || !frozenHeader) return { missing: true };
    const previousTop = scroller.scrollTop;
    const topBefore = frozenHeader.getBoundingClientRect().top;
    scroller.scrollTop = Math.min(220, scroller.scrollHeight - scroller.clientHeight);
    const topAfter = frozenHeader.getBoundingClientRect().top;
    const rect = frozenHeader.getBoundingClientRect();
    const hit = document.elementFromPoint(rect.left + Math.min(80, rect.width / 2), rect.top + rect.height / 2);
    const result = {
      missing: false,
      didScroll: scroller.scrollTop > 0,
      topBefore,
      topAfter,
      hitFrozenHeader: Boolean(hit?.closest?.(".dataTableHeader--frozen")),
      hitFrozenRow: Boolean(hit?.closest?.(".dataRow--frozenPane")),
    };
    scroller.scrollTop = previousTop;
    return result;
  });
  check(
    tab.id,
    "bug11-frozen-header-pinned-over-body",
    b11Metrics.missing !== true
      && b11Metrics.didScroll === true
      && Math.abs(b11Metrics.topBefore - b11Metrics.topAfter) <= TOLERANCE
      && b11Metrics.hitFrozenHeader === true
      && b11Metrics.hitFrozenRow === false,
    `top ${b11Metrics.topBefore} vs ${b11Metrics.topAfter}, hit header ${b11Metrics.hitFrozenHeader}, hit row ${b11Metrics.hitFrozenRow}`,
  );

  const b12Metrics = await page.evaluate(() => {
    const round = (value) => Math.round(value * 100) / 100;
    const frozenRows = [...document.querySelectorAll(".dataRow--frozenPane")].slice(0, 10);
    const pairs = frozenRows.map((frozenRow) => {
      const id = frozenRow.dataset.rowId ?? "";
      const scrollRow = document.querySelector(`.dataRow--scrollPane[data-row-id="${CSS.escape(id)}"]`);
      if (!scrollRow) return null;
      const frozenRect = frozenRow.getBoundingClientRect();
      const scrollRect = scrollRow.getBoundingClientRect();
      return {
        id,
        topDelta: round(Math.abs(frozenRect.top - scrollRect.top)),
        heightDelta: round(Math.abs(frozenRect.height - scrollRect.height)),
        frozenHeight: round(frozenRect.height),
        scrollHeight: round(scrollRect.height),
      };
    }).filter(Boolean);
    const worstTop = pairs.reduce((worst, pair) => (pair.topDelta > worst.topDelta ? pair : worst), { topDelta: 0, id: "" });
    const worstHeight = pairs.reduce((worst, pair) => (pair.heightDelta > worst.heightDelta ? pair : worst), { heightDelta: 0, id: "" });
    return {
      missing: pairs.length === 0,
      count: pairs.length,
      maxTopDelta: worstTop.topDelta,
      maxHeightDelta: worstHeight.heightDelta,
      topRowId: worstTop.id,
      heightRowId: worstHeight.id,
      heightSample: worstHeight.frozenHeight == null
        ? ""
        : `${worstHeight.frozenHeight}/${worstHeight.scrollHeight}`,
    };
  });
  check(
    tab.id,
    "bug12-frozen-scroll-row-sync",
    b12Metrics.missing !== true
      && b12Metrics.maxTopDelta <= TOLERANCE
      && b12Metrics.maxHeightDelta <= TOLERANCE,
    `pairs ${b12Metrics.count}, max top delta ${b12Metrics.maxTopDelta} (${b12Metrics.topRowId}), max height delta ${b12Metrics.maxHeightDelta} (${b12Metrics.heightRowId}) heights ${b12Metrics.heightSample}`,
  );

  if (tab.id === "sessions") {
    const sessionTitleCells = page.locator('.dataRow--frozenPane .dataCell[data-column="title"]');
    const sessionIdFallbackCount = await page.locator(".copyableSessionId.inSessionTable").count();
    const sessionPreviewRows = await sessionTitleCells.evaluateAll((cells) => ({
      count: cells.length,
      complete: cells.length > 0 && cells.every((cell) => {
        const messages = [...cell.querySelectorAll(".sessionPreviewMessage")];
        return messages.length === 2 && messages.every((message) => message.textContent?.includes("—"));
      }),
    }));
    check(
      tab.id,
      "session-list-no-id-fallback",
      sessionIdFallbackCount === 0
        && sessionPreviewRows.complete,
      `session ID fallback count ${sessionIdFallbackCount}, placeholder rows ${sessionPreviewRows.count}`,
    );
  }

  await page.evaluate(() => {
    const scroller = document.querySelector(".dataTableBodyScroll");
    if (!scroller) return;
    scroller.scrollLeft = 0;
    scroller.dispatchEvent(new Event("scroll"));
  });
  await page.mouse.move(0, 0);
  await page.waitForTimeout(40);
  const groupButton = page.locator(".dataTableHeader .dataHeaderGroupButton").first();
  if (await groupButton.count()) {
    const clearSelectionButton = page.locator(".actionBarClearButton").last();
    if (await clearSelectionButton.count()) {
      await clearSelectionButton.click({ force: true });
      await page.waitForFunction(
        () => !document.querySelector(".dataRow.selectionActive"),
        { timeout: 2000 },
      ).catch(() => {});
    }
    for (let attempt = 0; attempt < 20; attempt += 1) {
      const selectedRowCheckbox = page.locator(".dataTableFrozenPane .dataRow--frozenPane.rowSelected .rowSelection").first();
      if (await selectedRowCheckbox.count() === 0) break;
      await selectedRowCheckbox.click({ force: true });
      await page.waitForTimeout(30);
    }
    const currentGroupButton = page.locator(".dataTableHeader .dataHeaderGroupButton").first();
    if (await currentGroupButton.count() === 0) {
      check(tab.id, "bug3-group-button-stable", false, "group button disappeared while clearing selection");
    } else {
      await currentGroupButton.evaluate((button) => button.click());
    }
    await page.waitForFunction(
      () => Boolean(
        document.querySelector(".dataTableHeader .dataHeaderGroupButton.activeGroup")
        && document.querySelector(".dataTableFrozenPane .dataGroup")
        && document.querySelector(".dataTableScrollPane .dataGroup")
        && document.querySelector(".dataTableFrozenPane .dataGroup .dataRow--frozenPane")
        && document.querySelector(".dataTableScrollPane .dataGroup .dataRow--scrollPane"),
      ),
      { timeout: 2000 },
    ).catch(() => {});
    await page.waitForTimeout(350);
    const groupedMetrics = await page.evaluate(() => {
      const round = (value) => Math.round(value * 100) / 100;
      const frozenGroup = document.querySelector(".dataTableFrozenPane .dataGroup");
      const scrollGroup = document.querySelector(".dataTableScrollPane .dataGroup");
      const frozenHeading = frozenGroup?.querySelector('[data-accordion-part="heading"]');
      const scrollSpacer = scrollGroup?.querySelector(".dataSplitGroupSpacer");
      const scroller = document.querySelector(".dataTableBodyScroll");
      const frozenPane = document.querySelector(".dataTableFrozenPane");
      const frozenRows = [...document.querySelectorAll(".dataTableFrozenPane .dataGroup .dataRow--frozenPane")];
      const groups = [...document.querySelectorAll(".dataTableFrozenPane .dataGroup")];
      const hasActiveState = (row) => Boolean(row?.matches(".rowHover, .rowSelected, .menuActive, .selectionActive, [data-state=\"open\"], :has([data-state=\"open\"])"));
      const isSeparatorCandidate = (row) => {
        const group = row.closest(".dataGroup");
        const groupIndex = group ? groups.indexOf(group) : -1;
        const rowIndex = group ? [...group.querySelectorAll(".dataRow--frozenPane")].indexOf(row) : -1;
        const rowSlot = row.closest(".dataTableRowSlot");
        const previousRow = rowSlot?.previousElementSibling?.querySelector(".dataRow--frozenPane");
        return (groupIndex > 0 || rowIndex > 0) && !hasActiveState(row) && !hasActiveState(previousRow);
      };
      const hasScrollPair = (row) => Boolean(row.dataset.rowId && document.querySelector(`.dataTableScrollPane .dataRow--scrollPane[data-row-id="${CSS.escape(row.dataset.rowId)}"]`));
      const frozenRow = frozenRows.find((row) => isSeparatorCandidate(row) && !row.classList.contains("rowSelected") && hasScrollPair(row))
        ?? frozenRows.find((row) => isSeparatorCandidate(row) && hasScrollPair(row))
        ?? frozenRows.find((row) => !row.classList.contains("rowSelected") && hasScrollPair(row))
        ?? frozenRows.find(hasScrollPair)
        ?? null;
      const scrollRow = frozenRow?.dataset.rowId
        ? document.querySelector(`.dataTableScrollPane .dataRow--scrollPane[data-row-id="${CSS.escape(frozenRow.dataset.rowId)}"]`)
        : null;
      if (!frozenGroup || !scrollGroup || !frozenHeading || !scrollSpacer || !scroller || !frozenPane || !frozenRow || !scrollRow) {
        return { missing: true };
      }
      const previousScrollLeft = scroller.scrollLeft;
      scroller.scrollLeft = scroller.scrollWidth;
      const frozenHeadingRect = frozenHeading.getBoundingClientRect();
      const scrollSpacerRect = scrollSpacer.getBoundingClientRect();
      const frozenRowRect = frozenRow.getBoundingClientRect();
      const scrollRowRect = scrollRow.getBoundingClientRect();
      const scrollViewportRect = scroller.getBoundingClientRect();
      const frozenPaneRect = frozenPane.getBoundingClientRect();
      const isVisible = (backgroundColor) => backgroundColor !== "transparent" && backgroundColor !== "rgba(0, 0, 0, 0)";
      const scrollSpacerBackground = getComputedStyle(scrollSpacer).backgroundColor;
      const scrollRightInset = parseFloat(getComputedStyle(scroller).paddingRight) || 0;
      const visibleScrollRight = scrollViewportRect.right - scrollRightInset;
      const scrollHeaderCovered = scrollSpacerRect.left <= frozenPaneRect.right + 1.5
        && scrollSpacerRect.right >= visibleScrollRight - 1.5;
      scroller.scrollLeft = previousScrollLeft;
      return {
        missing: false,
        rowId: frozenRow.dataset.rowId,
        headingHeight: round(frozenHeadingRect.height),
        spacerHeight: round(scrollSpacerRect.height),
        rowTopDelta: round(Math.abs(frozenRowRect.top - scrollRowRect.top)),
        rowHeightDelta: round(Math.abs(frozenRowRect.height - scrollRowRect.height)),
        frozenRowTop: round(frozenRowRect.top),
        scrollRowTop: round(scrollRowRect.top),
        frozenSeparatorVisible: isVisible(getComputedStyle(frozenRow, "::before").backgroundColor),
        scrollSeparatorVisible: isVisible(getComputedStyle(scrollRow, "::before").backgroundColor),
        scrollSpacerBackground,
        scrollHeaderCovered,
        scrollSpacerLeft: round(scrollSpacerRect.left),
        scrollSpacerRight: round(scrollSpacerRect.right),
        frozenPaneRight: round(frozenPaneRect.right),
        viewportRight: round(visibleScrollRight),
      };
    });
    check(
      tab.id,
      "bug13-grouped-frozen-scroll-row-sync",
      groupedMetrics.missing !== true
        && groupedMetrics.headingHeight > 0
        && Math.abs(groupedMetrics.headingHeight - groupedMetrics.spacerHeight) <= TOLERANCE
        && groupedMetrics.rowTopDelta <= TOLERANCE
        && groupedMetrics.rowHeightDelta <= TOLERANCE,
      groupedMetrics.missing === true
        ? "missing grouped frozen/scroll rows"
        : `heading ${groupedMetrics.headingHeight}, spacer ${groupedMetrics.spacerHeight}, row ${groupedMetrics.rowId} top ${groupedMetrics.frozenRowTop}/${groupedMetrics.scrollRowTop} delta ${groupedMetrics.rowTopDelta}, height delta ${groupedMetrics.rowHeightDelta}`,
    );
    check(
      tab.id,
      "bug19-grouped-header-covers-scroll-pane",
      groupedMetrics.missing !== true
        && groupedMetrics.scrollHeaderCovered === true
        && groupedMetrics.scrollSpacerBackground !== "transparent"
        && groupedMetrics.scrollSpacerBackground !== "rgba(0, 0, 0, 0)",
      groupedMetrics.missing === true
        ? "missing grouped scroll spacer"
        : `covered ${groupedMetrics.scrollHeaderCovered}, background ${groupedMetrics.scrollSpacerBackground}, spacer ${groupedMetrics.scrollSpacerLeft}/${groupedMetrics.scrollSpacerRight}, frozen right ${groupedMetrics.frozenPaneRight}, viewport right ${groupedMetrics.viewportRight}`,
    );

    if (tab.id === "rules") {
      const stickyMetrics = await page.evaluate(() => {
        const round = (value) => Math.round(value * 100) / 100;
        const scroller = document.querySelector(".dataTableBodyScroll");
        const scrollSpacer = document.querySelector(".dataTableScrollPane .dataSplitGroupSpacer");
        if (!scroller || !scrollSpacer) return { missing: true };

        const previousTop = scroller.scrollTop;
        const previousLeft = scroller.scrollLeft;
        const maxScrollTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
        const targetTop = Math.min(maxScrollTop, Math.max(160, scroller.clientHeight * 0.6));
        scroller.scrollTop = targetTop;
        scroller.dispatchEvent(new Event("scroll", { bubbles: true }));

        const viewportRect = scroller.getBoundingClientRect();
        const scrollSpacerRect = scrollSpacer.getBoundingClientRect();
        const probeX = Math.min(viewportRect.right - 20, Math.max(scrollSpacerRect.left + 20, viewportRect.left + 20));
        const probeY = viewportRect.top + 10;
        const hit = document.elementFromPoint(probeX, probeY);
        const result = {
          missing: false,
          maxScrollTop: round(maxScrollTop),
          scrollTop: round(scroller.scrollTop),
          viewportTop: round(viewportRect.top),
          scrollSpacerTop: round(scrollSpacerRect.top),
          scrollStickyDelta: round(Math.abs(scrollSpacerRect.top - viewportRect.top)),
          scrollSpacerPosition: getComputedStyle(scrollSpacer).position,
          hitScrollSpacer: Boolean(hit?.closest?.(".dataSplitGroupSpacer")),
        };

        scroller.scrollTop = previousTop;
        scroller.scrollLeft = previousLeft;
        scroller.dispatchEvent(new Event("scroll", { bubbles: true }));
        return result;
      });
      check(
        tab.id,
        "bug25-grouped-scroll-spacer-sticky-on-vertical-scroll",
        stickyMetrics.missing !== true
          && stickyMetrics.maxScrollTop > 160
          && stickyMetrics.scrollTop > 0
          && stickyMetrics.scrollSpacerPosition === "sticky"
          && stickyMetrics.scrollStickyDelta <= TOLERANCE
          && stickyMetrics.hitScrollSpacer === true,
        stickyMetrics.missing === true
          ? "missing grouped sticky heading or scroll spacer"
          : `scroll ${stickyMetrics.scrollTop}/${stickyMetrics.maxScrollTop}, viewport/spacer top ${stickyMetrics.viewportTop}/${stickyMetrics.scrollSpacerTop}, position ${stickyMetrics.scrollSpacerPosition}, delta ${stickyMetrics.scrollStickyDelta}, hit spacer ${stickyMetrics.hitScrollSpacer}`,
      );
    }
    check(
      tab.id,
      "bug18-grouped-row-separators-visible",
      groupedMetrics.missing !== true
        && groupedMetrics.frozenSeparatorVisible === true
        && groupedMetrics.scrollSeparatorVisible === true,
      groupedMetrics.missing === true
        ? "missing grouped frozen/scroll rows"
        : `frozen separator ${groupedMetrics.frozenSeparatorVisible}, scroll separator ${groupedMetrics.scrollSeparatorVisible}`,
    );
    const activeGroupButton = page.locator(".dataTableHeader .dataHeaderGroupButton.activeGroup").first();
    if (await activeGroupButton.count()) await activeGroupButton.click({ force: true });
    await page.waitForTimeout(40);
  } else {
    check(tab.id, "bug13-grouped-frozen-scroll-row-sync", true, "no groupable header");
  }
  await page.evaluate(({ original }) => {
    const shell = document.querySelector(".dataTableShell--frozen");
    if (!shell) return;
    if (original) shell.style.setProperty("--data-scroll-grid-columns", original);
    else shell.style.removeProperty("--data-scroll-grid-columns");
  }, overflowFixture);
}

const { chromium } = loadPlaywrightCore();
let server;
let browser;

async function cleanup() {
  await browser?.close().catch(() => {});
  await server?.close().catch(() => {});
}

for (const signal of ["SIGINT", "SIGTERM"]) {
  process.once(signal, async () => {
    await cleanup();
    process.kill(process.pid, signal);
  });
}

try {
  server = await createServer({
    root: appDir,
    appType: "spa",
    logLevel: "error",
    server: { host: "127.0.0.1", port: PORT, strictPort: true },
  });
  await server.listen();

  browser = await chromium.launch({
    headless: true,
    executablePath: chromiumExecutablePath() ?? undefined,
  });

  const page = await browser.newPage({ viewport: { width: 1440, height: 1024 } });
  page.on("pageerror", (error) => {
    const detail = error instanceof Error ? error.stack ?? error.message : String(error);
    runtimePageErrors.push(detail);
    writeStderr("browser page error:", detail);
  });
  page.on("console", (message) => {
    if (message.type() === "error") writeStderr("browser console error:", message.text());
  });

  await page.addInitScript((report) => {
    const callbacks = new Map();
    const daemonEventQueue = [];
    const daemonEventWaiters = [];
    let nextCallbackId = 1;
    let sessionScanHandler = null;
    let analyticsOverviewReleased = false;
    const analyticsOverviewWaiters = [];
    const navigationEntry = performance.getEntriesByType("navigation")[0];
    let sessionsSnapshotReleased = navigationEntry?.type === "reload";
    const sessionsSnapshotWaiters = [];
    let skillEvidenceSessionId = "";
    const skillEvidenceInput = 'const r = await tools.exec_command({cmd:"cat /Users/dev/project-fixture/.codex/skills/tutti-test-audit/SKILL.md"});';
    const skillEvidenceTranscriptCursors = [];
    const sessionSnapshot = () => ({
      scopeKey: "workspace:/alignment-e2e",
      domain: "sessions",
      revision: 0,
      schemaVersion: 1,
      snapshotId: "sessions:alignment-e2e:0",
      payload: report.sessions.sessions,
    });
    window.__releaseSessionsSnapshot = () => {
      sessionsSnapshotReleased = true;
      const waiters = sessionsSnapshotWaiters.splice(0);
      waiters.forEach((resolve) => resolve(sessionSnapshot()));
    };
    window.__releaseAnalyticsOverview = () => {
      analyticsOverviewReleased = true;
      const waiters = analyticsOverviewWaiters.splice(0);
      waiters.forEach((resolve) => resolve());
    };
    window.__setSkillEvidenceSession = (sessionId) => {
      skillEvidenceSessionId = sessionId;
    };
    window.__clearSkillEvidenceSession = () => {
      skillEvidenceSessionId = "";
    };
    let skillUpdateAttempts = 0;
    const skillUpdateRequests = [];
    const unhandledCommands = [];
    const invokedCommands = [];
    const emittedEvents = [];
    const emitDaemonEvent = (event) => {
      emittedEvents.push(event);
      const waiters = daemonEventWaiters.splice(0);
      if (waiters.length > 0) waiters.forEach((resolve) => resolve(event));
      else daemonEventQueue.push(event);
    };
    const invokeDomainCommand = async (command, args) => {
      invokedCommands.push(command);
      if (command === "log_event") return null;
      if (command === "tokenizer_count") {
        return { counts: (args?.request?.texts ?? args?.texts ?? []).map((text) => text.length) };
      }
      if (command === "database_storage_status") return { bytes: 0 };
      if (command === "plugin:event|listen") {
        sessionScanHandler = callbacks.get(args.handler);
        return 1;
      }
      if (command === "plugin:event|unlisten") return null;
      if (command === "scan") return report;
      if (command === "settings_get") {
        return {
          appearance: "dark",
          lightTheme: "gruvbox",
          darkTheme: "gruvbox",
          terminal: "auto",
          editor: "vscode",
          developerMode: false,
          additionalSessionRoots: [],
          configProfiles: {},
        };
      }
      if (command === "device_name") return "Mock Device";
      if (command === "session_resume_target") return "terminal";
      if (command === "assistant_chat_sessions") return [];
      if (command === "analytics_revision") return 1;
      if (command === "bundled_skill_status") {
        return {
          name: "tendi",
          target: "codex",
          installed: true,
          current: true,
          promptHandled: true,
          shouldPrompt: false,
        };
      }
      if (command === "session_skill_index_status") {
        return { state: "idle", indexed: 0, total: 0, failed: 0 };
      }
      if (command === "session_skill_index_run") return { started: true };
      if (command === "session_skill_links") {
        if (args?.sessionId !== skillEvidenceSessionId) return [];
        return [{
          session_path: `/tmp/${skillEvidenceSessionId}.jsonl`,
          session_project: "/Users/dev/project-fixture",
          session_id: skillEvidenceSessionId,
          agent: "codex",
          session_title: "Skill evidence session",
          session_started_at: "2026-06-16T09:00:00Z",
          session_updated_at: "2026-06-16T18:00:00Z",
          session_message_count: 3,
          skill_name: "tutti-test-audit",
          skill_path: "/Users/dev/project-fixture/.codex/skills/tutti-test-audit/SKILL.md",
          skill_agent: "codex",
          skill_scope: "project",
          evidence_kind: "exec",
          evidence_text: skillEvidenceInput,
          evidence_time: null,
          confidence: "observed",
        }];
      }
      if (command === "analytics_overview") {
        const usage = {
          inputTokens: 10,
          cachedInputTokens: 2,
          cacheWriteInputTokens: 1,
          outputTokens: 8,
          reasoningOutputTokens: 0,
          totalTokens: 19,
        };
        const cost = { inputUsd: 0.01, cachedInputUsd: 0.001, cacheWriteInputUsd: 0, outputUsd: 0.02, totalUsd: 0.031 };
        const runs = { started: 1, completed: 1, unclosed: 0, totalMs: 100, maxMs: 100, timedCompleted: 0 };
        const analytics = {
          revision: 1,
          generatedAt: "2026-06-29T19:00:00Z",
          daysRequested: args?.days ?? 30,
          rankDays: args?.rankDays ?? 30,
          coverage: {
            first: "2026-06-29",
            last: "2026-06-29",
            totalSessions: 124,
            analyzedSessions: 1,
            indexingSessions: 123,
          },
          capabilities: [{
            agent: "codex",
            tokenUsage: true,
            reasoningTokens: false,
            explicitRuns: true,
            duration: false,
            rateLimitHistory: false,
          }],
          summary: {
            usage,
            cost,
            responses: 1,
            sessions: 1,
            runs,
            aborted: 0,
            abortedRate: 0,
            compacted: 0,
            compactedSessions: 0,
          },
          days: [{
            date: "2026-06-29",
            usage,
            cost,
            responses: 1,
            sessions: 1,
            sessionsByAgent: { codex: 1 },
            agents: [{ agent: "codex", usage, cost }],
            runsByAgent: { codex: 1 },
            runMsByAgent: { codex: 100 },
            toolsByAgent: {},
            toolsByProject: {},
            skillsByAgent: {},
            skillsByProject: {},
            runs,
            aborted: 0,
            compacted: 0,
            models: [
              { model: "mock-model-alpha-with-a-deliberately-long-name-for-horizontal-overflow", totalTokens: 8, inputTokens: 5, cachedInputTokens: 2, runs: 0, totalMs: 0, completedRuns: 0, cost },
              { model: "mock-model-beta-with-a-deliberately-long-name-for-horizontal-overflow", totalTokens: 5, inputTokens: 4, cachedInputTokens: 0, runs: 0, totalMs: 0, completedRuns: 0, cost },
              { model: "mock-model-gamma-with-a-deliberately-long-name-for-horizontal-overflow", totalTokens: 4, inputTokens: 3, cachedInputTokens: 0, runs: 0, totalMs: 0, completedRuns: 0, cost },
              { model: "mock-model-delta-with-a-deliberately-long-name-for-horizontal-overflow", totalTokens: 2, inputTokens: 1, cachedInputTokens: 0, runs: 0, totalMs: 0, completedRuns: 0, cost },
            ],
            projects: [{ id: "project-1", name: "Tendi", usage, responses: 1, sessions: 1, runs: 1, totalMs: 100, cost }],
            tools: [],
            skills: [],
            rateLimits: {},
          }],
          tools: [],
          skills: [],
          warnings: [],
        };
        if (analyticsOverviewReleased) return analytics;
        return new Promise((resolve) => analyticsOverviewWaiters.push(() => resolve(analytics)));
      }
      if (command === "agent_configs_list") {
        return [{
          agent: "codex",
          label: "Codex",
          path: "/tmp/tendi-codex.json",
          format: "json",
          exists: true,
        }];
      }
      if (command === "agent_config_watch") {
        return { path: args?.path ?? "/tmp/tendi-codex.json" };
      }
      if (command === "agent_config_read") {
        return {
          path: args?.path ?? "/tmp/tendi-codex.json",
          content: "{}",
          sha256: "config-sha",
          exists: true,
        };
      }
      if (command === "rule_file_read") {
        return { content: "# Mock rule\n", sha256: args?.path ? `rule-${args.path}` : "rule-sha" };
      }
      if (command === "hook_source_read") {
        return { content: "echo mock-hook\n", source_line: 1, path: args?.path ?? "" };
      }
      if (command === "terminal_apps_list") return [{ id: "auto", label: "Auto", available: true }];
      if (command === "cli_status") {
        return {
          state: "installed",
          supported: true,
          commandPath: "/usr/local/bin/tendi",
          bundledPath: null,
          pathConfigured: true,
          currentTarget: null,
          detail: "",
        };
      }
      if (command === "skills_refresh") {
        queueMicrotask(() => emitDaemonEvent({
          id: 1,
          event: "skills://updates",
          payload: {
            status: "completed",
            skills: null,
            updates: [{ id: "alpha-skill", name: "alpha-skill", status: "update-available", source_kind: "github" }],
            error: null,
          },
        }));
        return {
          skills: report.skills.skills,
          updateCheck: "started",
        };
      }
      if (command === "skills_list") return report.skills.skills;
      if (command === "peer_sync_status") return {
        config: {
          deviceId: "dev-e2e-mock",
          role: "off",
          listenAddr: "0.0.0.0:17890",
          remoteUrl: "",
          syncToken: "",
          currentRev: 0,
          categories: { skills: true, mcp: false, rules: true, hooks: false, prompts: true },
          excludedIds: [],
        },
        runtime: {
          state: "off",
          connectedPeers: 0,
          trackedItems: 0,
          endpoints: [],
        },
        activity: [],
      };
      if (command === "projects_list") return [
        {
          id: "project-1",
          name: "project-1",
          rootPath: "/Users/dev/.cursor/projects/project-1",
          scopeId: "project-1",
          status: "active",
          lastScannedAt: "2026-09-03T00:00:00Z",
        },
        {
          id: "project-2",
          name: "project-2",
          rootPath: "/Users/dev/.cursor/projects/project-2",
          scopeId: "project-2",
          status: "active",
          lastScannedAt: "2026-09-03T00:00:00Z",
        },
      ];
      if (command === "session_projects_list") return [];
      if (command === "project_scan_scopes_list") return [];
      if (command === "app_icon_set") return null;
      if (command === "plugin:image|new") return 1;
      if (command === "plugin:resources|close") return null;
      if (command === "plugin:window|set_icon") return null;
      if (command === "check_for_updates") return { status: "up-to-date" };
      if (command === "skills_targets") {
        return [
          { id: "claude", displayName: "Claude", supportsGlobal: true },
          { id: "codex", displayName: "Codex", supportsGlobal: true },
          { id: "cursor", displayName: "Cursor", supportsGlobal: true },
        ];
      }
      if (command === "prompts_list") return report.prompts.prompts;
      if (command === "sessions_ownership_snapshot") {
        return { epoch: "alignment", revision: 0, held: [] };
      }
      if (command === "sessions_snapshot") {
        if (sessionsSnapshotReleased) return sessionSnapshot();
        return new Promise((resolve) => sessionsSnapshotWaiters.push(resolve));
      }
      if (command === "sessions_list") {
        const request = args ?? {};
        const selectedProjects = new Set(request.selectedProjectKeys ?? []);
        const projectOptions = new Map();
        for (const session of report.sessions.sessions) {
          const key = session.project ?? "";
          const current = projectOptions.get(key);
          projectOptions.set(key, {
            key,
            label: key.split("/").filter(Boolean).at(-1) ?? "",
            title: key,
            count: (current?.count ?? 0) + 1,
          });
        }
        const field = (session, key) => {
          if (key === "messages") return session.message_count ?? 0;
          if (key === "turns") return session.turn_count ?? 0;
          if (key === "project") return session.project ?? "";
          if (key === "startedAt") return session.started_at ?? "";
          if (key === "updatedAt") return session.updated_at ?? "";
          return session[key] ?? "";
        };
        const direction = request.sortDirection === "asc" ? 1 : -1;
        const rows = report.sessions.sessions
          .filter((session) => (!request.agent || session.agent === request.agent)
            && (request.showChildSessions || !session.parent_session_id)
            && (selectedProjects.size === 0 || selectedProjects.has(session.project ?? ""))
            && (!request.query || [session.id, session.title, session.project]
              .some((value) => `${value ?? ""}`.toLowerCase().includes(`${request.query}`.toLowerCase()))))
          .sort((left, right) => direction * `${field(left, request.sortKey)}`.localeCompare(`${field(right, request.sortKey)}`, undefined, { numeric: true }));
        const pageSize = request.pageSize ?? 50;
        const pages = [];
        if (request.groupBy) {
          const groups = new Map();
          for (const row of rows) {
            const key = `${field(row, request.groupBy)}`;
            groups.set(key, [...(groups.get(key) ?? []), row]);
          }
          let pageRows = [];
          let start = 0;
          let groupCount = 0;
          for (const groupRows of groups.values()) {
            if (pageRows.length >= pageSize) {
              pages.push({ rows: pageRows, start, groupCount });
              start += pageRows.length;
              pageRows = [];
              groupCount = 0;
            }
            pageRows.push(...groupRows);
            groupCount += 1;
          }
          pages.push({ rows: pageRows, start, groupCount });
        } else {
          for (let start = 0; start < rows.length; start += pageSize) {
            pages.push({ rows: rows.slice(start, start + pageSize), start, groupCount: null });
          }
        }
        if (pages.length === 0) pages.push({ rows: [], start: 0, groupCount: request.groupBy ? 0 : null });
        const page = Math.min(request.page ?? 0, pages.length - 1);
        const selected = pages[page];
        const responseRows = request.query
          ? selected.rows.map((session) => ({ ...session, search_score: 1, search_snippet: "Matched ⟦session⟧ text" }))
          : selected.rows;
        return {
          revision: 0,
          rows: responseRows,
          projectOptions: [...projectOptions.values()],
          total: rows.length,
          childSessionCount: rows.filter((session) => session.parent_session_id).length,
          page,
          pageCount: pages.length,
          pageStart: selected.start,
          pageEnd: selected.start + selected.rows.length,
          groupCount: selected.groupCount,
        };
      }
      if (command === "sessions_scan_start") {
        queueMicrotask(() => {
          const recent = { id: 1, event: "sessions://scan", payload: { generation: 1, phase: "recent", upserts: report.sessions.sessions, deleted: [], scanned: report.sessions.sessions.length, complete: true, error: null } };
          const backfill = { id: 1, event: "sessions://scan", payload: { generation: 1, phase: "backfill", upserts: [], deleted: [], scanned: report.sessions.sessions.length, complete: true, error: null } };
          emitDaemonEvent(recent);
          emitDaemonEvent(backfill);
          sessionScanHandler?.(recent);
          sessionScanHandler?.(backfill);
        });
        return { generation: 1, started: true };
      }
      if (command === "session_transcript") {
        if (skillEvidenceSessionId && args?.path === `/tmp/${skillEvidenceSessionId}.jsonl`) {
          const cursor = args?.cursor ?? "";
          skillEvidenceTranscriptCursors.push(cursor);
          const hasTarget = cursor === "skill-evidence-page-2";
          return {
            items: hasTarget
              ? [{
                kind: "tool",
                body: skillEvidenceInput,
                tag: "exec",
                time: "10:02",
                command: skillEvidenceInput,
                result: "skill file loaded",
              }]
              : [
                { kind: "user", body: "Skill evidence prompt", tag: null, time: "10:00" },
                { kind: "assistant", body: "Reading the project skill", tag: null, time: "10:01" },
              ],
            locatorItems: [],
            warnings: [],
            nextCursor: hasTarget ? null : "skill-evidence-page-2",
            done: hasTarget,
            sourceVersion: "skill-evidence-v1",
            restartRequired: false,
            unchanged: false,
          };
        }
        return {
          items: Array.from({ length: 5 }, (_, index) => ([
            {
              kind: "user",
              body: `Locator prompt ${index + 1}`,
              tag: null,
              time: `10:0${index}`,
            },
            {
              kind: "assistant",
              body: `Locator response ${index + 1}`,
              tag: null,
              time: `10:0${index}`,
            },
          ])).flat(),
          locatorItems: Array.from({ length: 5 }, (_, index) => ({
            index: index * 2,
            label: `Locator prompt ${index + 1}`,
            response: `Locator response ${index + 1}`,
          })),
          warnings: [],
          nextCursor: null,
          done: true,
          sourceVersion: "",
          restartRequired: false,
          unchanged: false,
        };
      }
      if (command === "session_transcript_locator") {
        if (skillEvidenceSessionId && args?.path === `/tmp/${skillEvidenceSessionId}.jsonl`) {
          return { locatorItems: [], warnings: [], sourceVersion: "skill-evidence-v1" };
        }
        return {
          locatorItems: Array.from({ length: 5 }, (_, index) => ({
            index: index * 2,
            label: `Locator prompt ${index + 1}`,
            response: `Locator response ${index + 1}`,
          })),
          warnings: [],
          sourceVersion: "",
        };
      }
      if (command === "session_transcript_search") {
        return { hits: [], warnings: [], sourceVersion: "" };
      }
      if (command === "sessions_search") {
        return report.sessions.sessions.map((session, index) => ({
          ...session,
          search_score: report.sessions.sessions.length - index,
          search_snippet: "Matched ⟦session⟧ text",
        }));
      }
      if (command === "rules_list_grouped") return report.rules.rules;
      if (command === "hooks_list") return report.hooks.hooks;
      if (command === "mcp_list") return report.mcp.servers;
      if (command === "agents_list") return report.agents.agents;
      if (command === "skills_updates") {
        queueMicrotask(() => emitDaemonEvent({
          id: 3,
          event: "skills://updates",
          payload: {
            status: "completed",
            skills: null,
            updates: [{ id: "alpha-skill", name: "alpha-skill", status: "update-available", source_kind: "github" }],
            error: null,
          },
        }));
        return { updateCheck: "started" };
      }
      if (command === "skills_update_many") {
        skillUpdateRequests.push({ dryRun: args?.dryRun === true, previewId: args?.previewId ?? null });
        const plan = {
          file_changes: {
            changes: [{
              path: "skills/alpha-skill/SKILL.md",
              beforeSha256: null,
              before: "old",
              after: "new",
            }],
          },
          git_updates: [],
          directory_updates: [],
          skipped: [],
          source_updates: [],
          merge_issues: [],
        };
        if (args?.dryRun) {
          return {
            summary: "One file will be updated.",
            applied: false,
            canApply: true,
            plan,
            previewId: "mock-alpha-skill-preview",
            skills: null,
          };
        }
        skillUpdateAttempts += 1;
        if (skillUpdateAttempts === 1) throw new Error("mock update failed");
        report.skills.skills = report.skills.skills.map((skill) => (
          skill.name === "alpha-skill" ? { ...skill, update_status: "checkable" } : skill
        ));
        return {
          summary: "One file was updated.",
          applied: true,
          canApply: true,
          plan,
          previewId: null,
          updated: [],
        };
      }
      unhandledCommands.push(command);
      throw new Error(`Unhandled alignment e2e mock command: ${command}`);
    };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
    window.__TAURI_INTERNALS__ = {
      invoke: async (command, args) => {
        if (command === "daemon_invoke") {
          const request = args?.request ?? {};
          return {
            jsonrpc: "2.0",
            id: request.id,
            result: await invokeDomainCommand(request.method, request.params),
          };
        }
        if (command === "daemon_subscribe_events") return 1;
        if (command === "daemon_next_event") {
          if (daemonEventQueue.length > 0) return daemonEventQueue.shift();
          return new Promise((resolve) => daemonEventWaiters.push(resolve));
        }
        if (command === "daemon_unsubscribe_events") return null;
        return invokeDomainCommand(command, args);
      },
      transformCallback: (callback) => {
        const id = nextCallbackId++;
        callbacks.set(id, callback);
        return id;
      },
      unregisterCallback: (id) => callbacks.delete(id),
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
    };
    window.__alignmentMockDiagnostics = () => ({
      unhandledCommands: [...unhandledCommands],
      invokedCommands: [...invokedCommands],
      emittedEvents: emittedEvents.map((event) => event.event),
      skillEvidenceTranscriptCursors: [...skillEvidenceTranscriptCursors],
      skillUpdateAttempts,
      skillUpdateRequests: [...skillUpdateRequests],
    });
  }, buildReport());

  await page.goto(`http://127.0.0.1:${PORT}/`, { waitUntil: "domcontentloaded", timeout: 10000 });
  await page.getByRole("button", { name: "Skills", exact: true }).waitFor({ state: "visible", timeout: 5000 });
  await page.getByRole("heading", { name: "Overview", exact: true }).waitFor();
  await page.locator(".overviewPage").waitFor();
  await runPageHeaderChecks(page, "overview", "Overview", false);
  if (!frozenOnly) await runOverviewUsageChecks(page);
  const navLabels = await page.locator(".navItemLabel").evaluateAll((labels) => labels.map((label) => label.textContent?.trim() ?? ""));
  check(
    "navigation",
    "all-pages-listed",
    JSON.stringify(navLabels) === JSON.stringify(["Overview", "Skills", "Sessions", "Rules", "MCPs", "Hooks", "Prompts", "Configs", "Settings"]),
    navLabels.join(", "),
  );
  await page.getByRole("button", { name: "Skills", exact: true }).click();
  await page.getByRole("heading", { name: "Skills" }).waitFor();
  if (!frozenOnly) {
    await page.locator('.navItem[aria-label="Skills"]').waitFor({ state: "visible", timeout: 2000 });
    const navState = await page.evaluate(() => {
      const buttons = [...document.querySelectorAll(".navItem")];
      const active = document.querySelector('.navItem[aria-label="Skills"]');
      return {
        active: active?.classList.contains("active") === true && active?.getAttribute("aria-current") === "page",
        fontWeights: [...new Set(buttons.map((button) => getComputedStyle(button).fontWeight))],
      activeFontWeight: active ? getComputedStyle(active).fontWeight : "",
      };
    });
    check("navigation", "active-state-after-click", navState.active, "Skills should be the active navigation item");
    check("navigation", "active-tab-weight", navState.activeFontWeight === "500", `active weight: ${navState.activeFontWeight}`);
    check("navigation", "inactive-tab-weight", navState.fontWeights.includes("400"), `weights: ${navState.fontWeights.join(", ")}`);

    writeStdout("\n== installed agent filter ==");
    const filterTrigger = page.getByRole("button", { name: "Agent and scope filters" });
    if (await filterTrigger.count() === 0) {
      check("sidebar", "agent-filter-trigger", false, "missing agent and scope filter trigger");
    } else {
      await filterTrigger.click();
      const agentSubmenu = page.getByRole("menuitem", { name: "Agent", exact: true });
      if (await agentSubmenu.count() === 0) {
        check("sidebar", "agent-filter-submenu", false, "missing Agent filter submenu");
      } else {
        await agentSubmenu.hover();
        await page.waitForFunction(
          () => [...document.querySelectorAll('[role="menuitem"]')].some((item) => item.textContent?.includes("Claude")),
          { timeout: 2000 },
        ).catch(() => {});
        const agentOptions = await page.getByRole("menuitem").allTextContents();
        check("sidebar", "installed-agent-filter", agentOptions.some((label) => label.includes("Claude")), `options: ${agentOptions.join(", ")}`);
        check("sidebar", "uninstalled-agent-filter", !agentOptions.some((label) => label.includes("Ghost Agent")), `options: ${agentOptions.join(", ")}`);
      }
      await page.keyboard.press("Escape");
      await page.keyboard.press("Escape");
    }

    writeStdout("\n== req8 non-frozen fixture ==");
    await runReq8NonFrozenFixture(page);
    writeStdout("\n== frozen hover parity fixture ==");
    await runFrozenNativeHoverParityFixture(page);
    writeStdout("\n== shared badge padding ==");
    await runBadgePaddingChecks(page);
  }

  const tabsToRun = mcpOnly
    ? tabs.filter((item) => item.id === "mcp")
    : frozenOnly
      ? tabs.filter((item) => item.frozen)
      : tabs;
  for (const tab of tabsToRun) {
    writeStdout(`\n== ${tab.heading} ==`);
    if (tab.id !== "skills") {
      // Dismiss any overlay (e.g. a row click that opened an editor dialog)
      // left over from the previous tab before navigating.
      await page.keyboard.press("Escape").catch(() => {});
      await navigateToPage(page, tab.nav, tab.heading);
    }
    await page.getByRole("heading", { name: tab.heading, exact: true }).waitFor();
    await runPageHeaderChecks(page, tab.id, tab.heading, tab.compact);
    if (tab.id === "sessions") {
      if (!frozenOnly) {
        const initialDetailPanels = await page.locator(".transcriptPanelHost").count();
        check(
          tab.id,
          "bug-session-detail-no-fallback-flash",
          initialDetailPanels === 0,
          `${initialDetailPanels} detail panels before sessions load`,
        );
      }
      await page.evaluate(() => window.__releaseSessionsSnapshot?.());
    }
    try {
      await page.locator(".dataRow").first().waitFor({ timeout: frozenOnly ? 5000 : 30000 });
    } catch (error) {
      if (frozenOnly) {
        const diagnostics = await page.evaluate(() => ({
          heading: document.querySelector("h1")?.textContent?.trim() ?? "",
          body: document.body.textContent?.trim().slice(0, 800) ?? "",
          loading: document.querySelector(".loadingState")?.textContent?.trim() ?? "",
          tableRows: document.querySelectorAll(".dataRow").length,
          frozenRows: document.querySelectorAll(".dataRow--frozenPane").length,
          pageErrors: window.__alignmentMockDiagnostics?.() ?? null,
        }));
        writeStdout(`frozen e2e table bootstrap diagnostics: ${JSON.stringify(diagnostics)}`);
      }
      throw error;
    }

    if (tab.id === "prompts" && !frozenOnly) await runPromptRowActionsAlignmentChecks(page);

    if (tab.id === "sessions" && !frozenOnly) {
      const searchInput = page.getByPlaceholder("Search sessions");
      await searchInput.fill("session");
      await page.locator(".sessionSearchSnippet").first().waitFor();
      const activeSearchRow = page.locator(".dataTableFrozenPane .dataRow[data-row-id]").first();
      const activeSearchRowId = await activeSearchRow.getAttribute("data-row-id");
      await activeSearchRow.locator(".sessionTitleText").click();
      const searchScroller = page.locator(".dataTableBodyScroll");
      await searchScroller.evaluate((node) => {
        node.scrollTop = node.scrollHeight;
        node.dispatchEvent(new Event("scroll"));
      });
      await page.waitForFunction((rowId) => {
        const node = document.querySelector(".dataTableBodyScroll");
        const row = [...(node?.querySelectorAll(".dataTableFrozenPane [data-row-id]") ?? [])]
          .find((candidate) => candidate.dataset.rowId === rowId);
        if (!node || !row || node.scrollTop <= 0) return false;
        const viewport = node.getBoundingClientRect();
        const header = node.querySelector(".dataTableHeader");
        const visibleTop = Math.max(viewport.top, header?.getBoundingClientRect().bottom ?? viewport.top);
        const bounds = row.getBoundingClientRect();
        return bounds.bottom <= visibleTop || bounds.top >= viewport.bottom;
      }, activeSearchRowId, { timeout: 2000 });
      const listLocator = page.getByRole("button", { name: "Locate session in list" });
      await listLocator.waitFor();
      const targetOutsideViewportBeforeLocate = await searchScroller.evaluate((node, rowId) => {
        const row = [...node.querySelectorAll(".dataTableFrozenPane [data-row-id]")]
          .find((candidate) => candidate.dataset.rowId === rowId);
        if (!row) return false;
        const viewport = node.getBoundingClientRect();
        const header = node.querySelector(".dataTableHeader");
        const visibleTop = Math.max(viewport.top, header?.getBoundingClientRect().bottom ?? viewport.top);
        const bounds = row.getBoundingClientRect();
        return bounds.bottom <= visibleTop || bounds.top >= viewport.bottom;
      }, activeSearchRowId);
      await listLocator.click();
      await page.waitForFunction((rowId) => {
        const scroll = document.querySelector(".dataTableBodyScroll");
        const row = [...(scroll?.querySelectorAll("[data-row-id]") ?? [])]
          .find((candidate) => candidate.dataset.rowId === rowId);
        if (!scroll || !row) return false;
        const viewport = scroll.getBoundingClientRect();
        const bounds = row.getBoundingClientRect();
        return bounds.top >= viewport.top - 1 && bounds.bottom <= viewport.bottom + 1;
      }, activeSearchRowId);
      const locateState = {
        query: await searchInput.inputValue(),
        snippets: await page.locator(".sessionSearchSnippet").count(),
        locatorVisible: await listLocator.isVisible().catch(() => false),
      };
      check(
        tab.id,
        "bug-session-list-locator-preserves-search",
        Boolean(activeSearchRowId)
          && targetOutsideViewportBeforeLocate
          && locateState.query === "session"
          && locateState.snippets > 0
          && locateState.locatorVisible === false,
        `row ${activeSearchRowId || "missing"}, outside viewport ${targetOutsideViewportBeforeLocate}, query ${locateState.query}, snippets ${locateState.snippets}, locator visible ${locateState.locatorVisible}`,
      );
      await page.getByRole("button", { name: "Collapse session detail", exact: true }).click();
      const workspaceSortButton = page.locator('.dataHeaderCell[data-column="project"] [aria-label="Sort by Project"]');
      const workspaceGroupButton = page.locator('.dataHeaderCell[data-column="project"] [aria-label="Group by Project"]');
      const workspaceSortEnabled = await workspaceSortButton.count() === 1;
      if (workspaceSortEnabled) {
        await workspaceSortButton.click();
        await page.waitForTimeout(40);
      }
      const workspaceGroupInactive = await workspaceGroupButton.getAttribute("aria-pressed") === "false";
      const workspaceValues = await page.locator('.dataRow--scrollPane .dataCell[data-column="project"]').allTextContents();
      const expectedWorkspaceValues = [...workspaceValues].sort((left, right) => left.localeCompare(right, undefined, { numeric: true }));
      check(
        tab.id,
        "bug15-header-sort-and-group-actions",
        workspaceSortEnabled
          && workspaceGroupInactive
          && JSON.stringify(workspaceValues) === JSON.stringify(expectedWorkspaceValues),
        `sort button ${workspaceSortEnabled ? "enabled" : "missing"}, group inactive ${workspaceGroupInactive}, workspaces ${workspaceValues.join(", ")}`,
      );
      const headerControlSpacing = await page.locator('.dataHeaderCell[data-column="project"]').evaluate((header) => {
        const round = (value) => Math.round(value * 100) / 100;
        const label = header.querySelector(".dataHeaderSortLabelButton > span:first-child");
        const sortIcon = header.querySelector(".dataHeaderSortIcon");
        const sortButton = header.querySelector(".dataHeaderSortLabelButton");
        const groupButton = header.querySelector(".dataHeaderGroupButton");
        if (!label || !sortIcon || !sortButton || !groupButton) return { missing: true };
        const labelRect = label.getBoundingClientRect();
        const sortIconRect = sortIcon.getBoundingClientRect();
        const sortButtonRect = sortButton.getBoundingClientRect();
        const groupButtonRect = groupButton.getBoundingClientRect();
        return {
          missing: false,
          sortGap: round(sortIconRect.left - labelRect.right),
          groupGap: round(groupButtonRect.left - sortButtonRect.right),
          groupWidth: round(groupButtonRect.width),
        };
      });
      check(
        tab.id,
        "bug16-header-control-spacing",
        headerControlSpacing.missing !== true
          && Math.abs(headerControlSpacing.sortGap - headerControlSpacing.groupGap) <= TOLERANCE
          && headerControlSpacing.groupWidth === 16,
        headerControlSpacing.missing === true
          ? "missing header controls"
          : `sort gap ${headerControlSpacing.sortGap}px, group gap ${headerControlSpacing.groupGap}px, group width ${headerControlSpacing.groupWidth}px`,
      );
      await workspaceSortButton.hover();
      const groupOpacityOnHover = await workspaceGroupButton.evaluate((button) => getComputedStyle(button).opacity);
      await page.locator(".sessionListBody").hover({ position: { x: 4, y: 4 } });
      const groupOpacityAtRest = await workspaceGroupButton.evaluate((button) => getComputedStyle(button).opacity);
      check(
        tab.id,
        "bug17-group-control-visibility",
        groupOpacityAtRest === "0" && groupOpacityOnHover === "1",
        `rest opacity ${groupOpacityAtRest}, hover opacity ${groupOpacityOnHover}`,
      );
      await searchInput.fill("");
    }

    if (tab.id === "skills" && !frozenOnly) {
      const updateButton = page.getByRole("button", { name: "Update alpha-skill" });
      if (await updateButton.count() === 0) {
        const diagnostics = await page.evaluate(() => window.__alignmentMockDiagnostics?.() ?? null);
        check(tab.id, "bug-update-badge-visible", false, `missing update badge; diagnostics ${JSON.stringify(diagnostics)}`);
      } else {
        await updateButton.click();
      const updateDialog = page.locator(".confirmDialogPanel");
      await updateDialog.getByRole("button", { name: "Apply updates" }).click();
      const updateFailure = page.locator(".appToast--error").filter({ hasText: "mock update failed" });
      const updateFailureVisible = await updateFailure.waitFor({ state: "attached", timeout: 3000 }).then(() => true).catch(() => false);
      if (!updateFailureVisible) {
        const diagnostics = await page.evaluate(() => ({
          body: document.body.textContent?.trim().slice(-1200) ?? "",
          alerts: [...document.querySelectorAll('[role="alert"]')].map((alert) => alert.textContent?.trim() ?? ""),
          mock: window.__alignmentMockDiagnostics?.() ?? null,
        }));
        throw new Error(`skill update apply did not show the expected failure: ${JSON.stringify(diagnostics)}`);
      }
      check(
        tab.id,
        "bug-update-failure-keeps-dialog-open",
        await updateDialog.isVisible() && (await updateFailure.textContent())?.includes("mock update failed"),
        `dialog visible ${await updateDialog.isVisible()}, error ${await updateFailure.textContent()}`,
      );
      await updateDialog.getByRole("button", { name: "Apply updates" }).click();
      await updateDialog.waitFor({ state: "hidden" });
      check(
        tab.id,
        "bug-update-success-clears-availability",
        await page.getByRole("button", { name: "View update for alpha-skill" }).count() === 0,
        "update badge should disappear after the retry succeeds",
      );

      const originGroupButton = page.locator('.dataHeaderCell[data-column="origin"] .dataHeaderGroupButton');
      const visibilityGroupButton = page.locator('.dataHeaderCell[data-column="visibility"] .dataHeaderGroupButton');
      await visibilityGroupButton.click();
      await page.getByRole("button", { name: "Refresh skills and check updates" }).click();
      await page.waitForTimeout(40);
      const visibilityGroupingPersisted = await visibilityGroupButton.getAttribute("aria-pressed");
      check(
        tab.id,
        "bug-grouping-persists-after-refresh",
        visibilityGroupingPersisted === "true",
        `visibility grouping aria-pressed ${visibilityGroupingPersisted}`,
      );
      if (visibilityGroupingPersisted === "true") {
        await originGroupButton.click();
        await page.waitForTimeout(40);
      }
      }
    }

    // --- req3: header(s) align with the first row text column --------------
    // Measure the actual rendered TEXT (leftmost glyph) of the title, the list
    // header label and the row's first text cell — not the container box — so
    // padding inside e.g. a sort button cannot hide a misalignment.
    const layout = await page.evaluate((listHeader) => {
      const round = (value) => Math.round(value * 100) / 100;
      // Left edge of the first visible glyph inside `el`. Walks to the first
      // non-empty TEXT NODE and measures it directly, so element boxes (e.g. a
      // width:100% sort button with inner padding) cannot mask where the text
      // actually starts.
      const textLeft = (el) => {
        if (!el) return null;
        const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
        let node;
        while ((node = walker.nextNode())) {
          if (!node.textContent.trim()) continue;
          const range = document.createRange();
          range.selectNodeContents(node);
          for (const rect of range.getClientRects()) {
            if (rect.width > 0 && rect.height > 0) return round(rect.left);
          }
        }
        return round(el.getBoundingClientRect().left);
      };
      const h1 = document.querySelector(".pageHeader h1");
      const firstCell = document.querySelector(".dataRow .dataCell");
      let listHeaderEl = null;
      if (listHeader === "section") {
        listHeaderEl = document.querySelector(".dataGroup .sectionHeaderLabel");
      } else if (listHeader === "table") {
        listHeaderEl = document.querySelector(".dataTableHeader .dataHeaderCell");
      }
      return {
        h1Left: textLeft(h1),
        firstCellLeft: textLeft(firstCell),
        listHeaderLeft: listHeaderEl ? textLeft(listHeaderEl) : null,
      };
    }, tab.listHeader);

    const firstTextReference = tab.id === "mcp" ? layout.listHeaderLeft : layout.firstCellLeft;
    check(
      tab.id,
      "req3-title",
      layout.h1Left !== null && firstTextReference !== null && Math.abs(layout.h1Left - firstTextReference) <= TOLERANCE,
      `page title text left ${layout.h1Left} vs first text reference ${firstTextReference}`,
    );
    if (tab.listHeader !== "none") {
      check(
        tab.id,
        "req3-listhead",
        layout.listHeaderLeft !== null && firstTextReference !== null && Math.abs(layout.listHeaderLeft - firstTextReference) <= TOLERANCE,
        `list header text left ${layout.listHeaderLeft} vs first text reference ${firstTextReference}`,
      );
    }

    // Named headers and first-row cells must share each column's grid track.
    // This catches scrollbar/right-inset space being applied to only header or
    // body, which shifts all columns after a flexible first column.
    const columnAlignment = await page.evaluate(() => {
      const round = (value) => Math.round(value * 100) / 100;
      return [...document.querySelectorAll(".dataHeaderCell[data-column]")]
        .map((header) => {
          const column = header.dataset.column;
          const cell = column
            ? document.querySelector(`.dataRow .dataCell[data-column="${CSS.escape(column)}"]`)
            : null;
          return {
            column,
            named: Boolean(header.textContent?.trim()),
            headerLeft: round(header.getBoundingClientRect().left),
            cellLeft: cell ? round(cell.getBoundingClientRect().left) : null,
          };
        })
        .filter(({ named, cellLeft }) => named && cellLeft !== null);
    });
    const misalignedColumns = columnAlignment.filter(({ headerLeft, cellLeft }) => Math.abs(headerLeft - cellLeft) > TOLERANCE);
    check(
      tab.id,
      "req3-column-heads",
      columnAlignment.length > 0 && misalignedColumns.length === 0,
      columnAlignment.length === 0
        ? "no named header/cell pairs"
        : (misalignedColumns.length === 0 ? columnAlignment : misalignedColumns)
          .map(({ column, headerLeft, cellLeft }) => `${column}:${headerLeft}/${cellLeft}`)
          .join(", "),
    );

    // --- req6: row separator starts on the text rail ------------------------
    const separatorAlign = await page.evaluate(() => {
      const round = (value) => Math.round(value * 100) / 100;
      const textLeft = (el) => {
        if (!el) return null;
        const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
        let node;
        while ((node = walker.nextNode())) {
          if (!node.textContent.trim()) continue;
          const range = document.createRange();
          range.selectNodeContents(node);
          for (const rect of range.getClientRects()) {
            if (rect.width > 0 && rect.height > 0) return round(rect.left);
          }
        }
        return round(el.getBoundingClientRect().left);
      };
      const rows = [...document.querySelectorAll(".dataRow.rowFrame")];
      const target = rows.find((row) => {
        const bg = getComputedStyle(row, "::before").backgroundColor;
        return bg !== "rgba(0, 0, 0, 0)" && bg !== "transparent";
      }) ?? rows[1] ?? rows[0];
      if (!target) return { missing: true };
      const rowRect = target.getBoundingClientRect();
      const beforeLeft = parseFloat(getComputedStyle(target, "::before").left);
      const firstCell = target.querySelector(".dataCell");
      return {
        separatorLeft: round(rowRect.left + (Number.isNaN(beforeLeft) ? 0 : beforeLeft)),
        textLeft: textLeft(firstCell),
      };
    });
    const separatorReference = tab.id === "mcp" ? layout.listHeaderLeft : separatorAlign.textLeft;
    check(
      tab.id,
      "req6-separator",
      separatorAlign.missing !== true
        && separatorReference !== null
        && Math.abs(separatorAlign.separatorLeft - separatorReference) <= TOLERANCE,
      `separator left ${separatorAlign.separatorLeft} vs text reference ${separatorReference}`,
    );

    // --- req7: header rule inset + group counts -----------------------------
    if (tab.tableHeader) {
      const headerSep = await page.evaluate(() => {
        const round = (value) => Math.round(value * 100) / 100;
        // The header underline is the sticky header's own `::after` rule.
        const page = document.querySelector(".sessionListPane") ?? document.querySelector(".promptsPage");
        const header = page?.querySelector(".dataTableHeader--frozen") ?? page?.querySelector(".dataTableHeader");
        const pageHeader = page?.querySelector(".pageHeader");
        const tableBody = page?.querySelector(".sessionListBody") ?? page?.querySelector(".dataTableBodyScroll");
        const row = page?.querySelector(".dataRow.rowFrame");
        if (!header || !pageHeader || !tableBody || !row) return { missing: true };
        const headerRect = header.getBoundingClientRect();
        const afterLeft = parseFloat(getComputedStyle(header, "::after").left);
        const rowRect = row.getBoundingClientRect();
        const beforeLeft = parseFloat(getComputedStyle(row, "::before").left);
        return {
          headerSepLeft: round(headerRect.left + (Number.isNaN(afterLeft) ? 0 : afterLeft)),
          rowSepLeft: round(rowRect.left + (Number.isNaN(beforeLeft) ? 0 : beforeLeft)),
          ruleLeft: round(headerRect.left),
          headerTop: round(headerRect.top),
          headerSepTop: round(headerRect.bottom - 1),
          pageHeaderBottom: round(pageHeader.getBoundingClientRect().bottom),
          pageHeaderGap: round(Number.parseFloat(getComputedStyle(pageHeader).marginBottom) || 0),
          tableBodyTop: round(tableBody.getBoundingClientRect().top),
          headerHeight: round(headerRect.height),
        };
      });
      check(
        tab.id,
        "req7-header-sep",
        headerSep.missing !== true
          && Math.abs(headerSep.headerSepLeft - headerSep.rowSepLeft) <= TOLERANCE,
        `header rule left ${headerSep.headerSepLeft} vs row rule left ${headerSep.rowSepLeft}`,
      );
      check(
        tab.id,
        "req7-header-sep-inset",
        headerSep.missing !== true
          && headerSep.headerSepLeft - headerSep.ruleLeft > TOLERANCE,
        `header rule left ${headerSep.headerSepLeft} vs rule left ${headerSep.ruleLeft}`,
      );
      check(
        tab.id,
        "req7-header-sep-border",
        headerSep.missing !== true,
        "header rule element should exist",
      );
      check(
        tab.id,
        "req7-header-sep-y",
        headerSep.missing !== true
          && Math.abs(headerSep.headerTop - (headerSep.pageHeaderBottom + headerSep.pageHeaderGap)) <= TOLERANCE
          && Math.abs(headerSep.headerTop - headerSep.tableBodyTop) <= TOLERANCE,
        `table header top ${headerSep.headerTop}px vs page header bottom + gap ${headerSep.pageHeaderBottom + headerSep.pageHeaderGap}px and table body top ${headerSep.tableBodyTop}px (underline y ${headerSep.headerSepTop}px, height ${headerSep.headerHeight}px)`,
      );
    }

    if (tab.id === "skills") {
      const groupCounts = await page.evaluate(() => [...document.querySelectorAll(".dataTableFrozenPane .dataGroup")].map((group) => {
        const label = group.querySelector(".sectionHeaderLabel")?.textContent?.trim() ?? "";
        const countText = group.querySelector(".sectionHeaderCount")?.textContent?.trim() ?? "";
        const count = Number.parseInt(countText, 10);
        const rows = group.querySelectorAll(".dataRow").length;
        return { label, count, rows, hasCount: countText.length > 0 };
      }));
      const countsOk = groupCounts.length > 0 && groupCounts.every((group) => group.hasCount && group.count === group.rows);
      check(
        tab.id,
        "req7-group-count",
        countsOk,
        groupCounts.map((group) => `${group.label}:${group.count}/${group.rows}`).join(", ") || "no groups",
      );
    }

    if (!frozenOnly && ["skills", "rules", "hooks", "mcp"].includes(tab.id)) {
      const scopes = await page.evaluate(() => [...new Set(
        [...document.querySelectorAll(".dataTableScrollPane [data-column='scope']")]
          .map((node) => node.textContent?.trim() ?? ""),
      )].sort());
      const expectedScopes = {
        skills: ["Global", "Project"],
        rules: ["Global", "Project"],
        hooks: ["Global"],
        mcp: ["Global", "project-1", "project-2"],
      }[tab.id];
      check(
        tab.id,
        "scope-values-are-explicit",
        JSON.stringify(scopes) === JSON.stringify(expectedScopes),
        `scopes ${scopes.join(", ")} expected ${expectedScopes.join(", ")}`,
      );
    }

    // --- req5: scroll overscroll + pinned table header ----------------------
    const scrollMetrics = await page.evaluate(({ tableHeader, clampHeight }) => {
      const round = (value) => Math.round(value * 100) / 100;
      const scroller = document.querySelector(".dataTableBodyScroll");
      if (!scroller) return { missing: true };
      const style = getComputedStyle(scroller);
      if (clampHeight) scroller.style.maxHeight = `${clampHeight}px`;
      const header = document.querySelector(".dataTableHeader--scroll") ?? document.querySelector(".dataTableHeader");
      const metrics = {
        overscrollX: style.overscrollBehaviorX,
        overscrollY: style.overscrollBehaviorY,
        scrollable: scroller.scrollHeight > scroller.clientHeight + 1,
      };
      if (tableHeader && header) {
        metrics.headerInsideScroller = scroller.contains(header);
        metrics.headerPosition = getComputedStyle(header).position;
        if (metrics.scrollable) {
          const topBefore = round(header.getBoundingClientRect().top);
          const previousTop = scroller.scrollTop;
          scroller.scrollTop = Math.min(160, scroller.scrollHeight - scroller.clientHeight);
          metrics.headerTopBefore = topBefore;
          metrics.headerTopAfter = round(header.getBoundingClientRect().top);
          metrics.didScroll = scroller.scrollTop > 0;
          scroller.scrollTop = previousTop;
        }
      }
      return metrics;
    }, { tableHeader: tab.tableHeader, clampHeight: 240 });

    check(
      tab.id,
      "req5-scroll",
      !scrollMetrics.missing,
      "data table body scroller should exist",
    );
    if (!scrollMetrics.missing) {
      check(
        tab.id,
        "req5-overscroll-x",
        scrollMetrics.overscrollX === "none",
        `horizontal overscroll ${scrollMetrics.overscrollX}`,
      );
      check(
        tab.id,
        "req5-overscroll-y",
        scrollMetrics.overscrollY === "auto",
        `vertical overscroll ${scrollMetrics.overscrollY}`,
      );
      if (tab.tableHeader) {
        check(
          tab.id,
          "req5-header-sticky",
          tab.frozen
            ? scrollMetrics.headerInsideScroller === false && scrollMetrics.headerPosition === "relative"
            : scrollMetrics.headerInsideScroller === true && scrollMetrics.headerPosition === "sticky",
          tab.frozen
            ? `split header position ${scrollMetrics.headerPosition} (outside scroller: ${scrollMetrics.headerInsideScroller === false})`
            : `table header position ${scrollMetrics.headerPosition} (inside scroller: ${scrollMetrics.headerInsideScroller})`,
        );
        if (scrollMetrics.scrollable) {
          check(
            tab.id,
            "req5-header-pin",
            scrollMetrics.didScroll
              && scrollMetrics.headerTopBefore !== undefined
              && Math.abs(scrollMetrics.headerTopBefore - scrollMetrics.headerTopAfter) <= TOLERANCE,
            `header top ${scrollMetrics.headerTopBefore} vs ${scrollMetrics.headerTopAfter} after scroll`,
          );
        } else {
          check(tab.id, "req5-header-pin", false, "table body should scroll for header pin check");
        }
      }
    }

    if (tab.id === "sessions" && !frozenOnly) {
      const pageSize = page.getByRole("combobox", { name: "Rows per page" });
      await pageSize.click();
      await page.getByRole("option", { name: "100", exact: true }).click();
      await page.waitForFunction(() => document.querySelector(".sessionPagerInfo")?.textContent?.includes("1-100"));
      const scroller = page.locator(".dataTableBodyScroll");
      await scroller.evaluate((node) => {
        node.scrollTop = node.scrollHeight;
        node.dispatchEvent(new Event("scroll", { bubbles: true }));
      });
      const reachedScrollEnd = await page.waitForFunction(() => {
        const node = document.querySelector(".dataTableBodyScroll");
        return node && node.scrollHeight - node.clientHeight - node.scrollTop <= 1;
      }, { timeout: 2000 }).then(() => true).catch(() => false);
      check(
        tab.id,
        "req5-page-size-scroll-end",
        reachedScrollEnd,
        "session table did not reach the end after selecting 100 rows",
      );
      await pageSize.click();
      await page.getByRole("option", { name: "50", exact: true }).click();
      await page.waitForFunction(() => document.querySelector(".sessionPagerInfo")?.textContent?.includes("1-50"));
      const virtualScrollEnd = await page.evaluate(async (tolerance) => {
        await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const node = document.querySelector(".dataTableBodyScroll");
        const seek = document.querySelector(".dataTableVirtualSeek");
        const rows = [...document.querySelectorAll(".dataTableFrozenPane .dataRow[data-row-id]")];
        const firstRow = rows[0];
        if (!node || !seek || !firstRow) return { missing: true };
        const viewport = node.getBoundingClientRect();
        const row = firstRow.getBoundingClientRect();
        return {
          missing: false,
          scrollTop: node.scrollTop,
          seekVisible: seek.classList.contains("dataTableVirtualSeek--visible"),
          renderedRows: rows.length,
          firstRowVisible: row.top >= viewport.top - tolerance && row.top < viewport.bottom,
        };
      }, TOLERANCE);
      check(
        tab.id,
        "bug22-paged-virtual-scroll-resets-after-page-shrink",
        !virtualScrollEnd.missing
          && virtualScrollEnd.scrollTop <= 1
          && virtualScrollEnd.seekVisible === false
          && virtualScrollEnd.renderedRows > 0
          && virtualScrollEnd.firstRowVisible === true,
        virtualScrollEnd.missing
          ? "missing session virtual scroller, seek layer, or first row"
          : `scroll top ${virtualScrollEnd.scrollTop}, seek visible ${virtualScrollEnd.seekVisible}, rendered rows ${virtualScrollEnd.renderedRows}, first row visible ${virtualScrollEnd.firstRowVisible}`,
      );

      await page.getByRole("button", { name: "Next page" }).click();
      await page.waitForFunction(() => document.querySelector(".sessionPagerInfo")?.textContent?.includes("51-100"));
      await page.evaluate(() => {
        window.__sessionPaginationInvalidFrame = false;
        const capturePaginationState = () => {
          const controls = document.querySelector(".sessionPagerControls")?.textContent ?? "";
          const rowCount = document.querySelectorAll(".dataTableFrozenPane .dataRow[data-row-id]").length;
          if (controls.includes("2 / 1") || (controls.includes("1 / 1") && rowCount === 0)) {
            window.__sessionPaginationInvalidFrame = true;
          }
        };
        window.__sessionPaginationObserver = new MutationObserver(capturePaginationState);
        window.__sessionPaginationObserver.observe(document.querySelector(".sessionListPane") ?? document.body, {
          childList: true,
          subtree: true,
          characterData: true,
        });
        const samplePaginationFrame = () => {
          capturePaginationState();
          window.__sessionPaginationFrame = requestAnimationFrame(samplePaginationFrame);
        };
        window.__sessionPaginationFrame = requestAnimationFrame(samplePaginationFrame);
      });
      const searchInput = page.getByPlaceholder("Search sessions");
      await searchInput.fill("Session number 1");
      await page.waitForFunction(() => document.querySelector(".sessionPagerControls")?.textContent?.includes("1 / 1"));
      const paginationInvalidFrame = await page.evaluate(async () => {
        await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        window.__sessionPaginationObserver?.disconnect();
        cancelAnimationFrame(window.__sessionPaginationFrame);
        const invalidFrameObserved = window.__sessionPaginationInvalidFrame === true;
        delete window.__sessionPaginationObserver;
        delete window.__sessionPaginationFrame;
        delete window.__sessionPaginationInvalidFrame;
        return invalidFrameObserved;
      });
      check(
        tab.id,
        "bug22-filter-never-projects-an-invalid-page",
        paginationInvalidFrame === false,
        `invalid pagination frame observed ${paginationInvalidFrame}`,
      );
      await searchInput.fill("");
      await page.waitForFunction(() => document.querySelector(".sessionPagerInfo")?.textContent?.includes("1-50"));
    }

    if (!tab.selectable) {
      await runReq8TabChecks(page, tab);
      await runFrozenCapabilityChecks(page, tab);
      await runFrozenBugSmokeChecks(page, tab);
      if (tab.id === "sessions" && !frozenOnly) {
        await runSessionSkillEvidenceChecks(page);
        await runSessionLocatorChecks(page);
      }
      continue;
    }

    // --- req1: checkbox hidden by default, revealed on hover ---------------
    const rowSelector = tab.frozen
      ? '.dataTableFrozenPane .dataRow[data-row-selectable="true"]'
      : '.dataRow[data-row-selectable="true"]';
    const rowId = await page.evaluate(
      (selector) => document.querySelector(selector)?.dataset.rowId ?? null,
      rowSelector,
    );
    check(tab.id, "req1-rowexists", Boolean(rowId), `selectable row id ${rowId}`);
    if (!rowId) continue;
    const rowLocator = () => page.locator(rowSelector).first();
    const row = rowLocator();

    const hiddenOpacity = await row.locator(".rowSelection").evaluate((node) => getComputedStyle(node).opacity);
    check(tab.id, "req1-hidden", hiddenOpacity === "0", `default checkbox opacity ${hiddenOpacity}`);

    await rowLocator().hover({ force: true });
    let revealed = "0";
    try {
      await page.waitForFunction(
        (selector) => {
          const node = document.querySelector(`${selector} .rowSelection`);
          return node && getComputedStyle(node).opacity === "1";
        },
        rowSelector,
        { timeout: 2000 },
      );
      revealed = "1";
    } catch {
      revealed = await rowLocator().locator(".rowSelection").evaluate((node) => getComputedStyle(node).opacity);
    }
    check(tab.id, "req1-reveal", revealed === "1", `hovered checkbox opacity ${revealed}`);

    // --- req2: row checkbox aligns with bottom-bar checkbox ----------------
    await rowLocator().locator(".rowSelection").click({ force: true });
    await page.locator(".actionBar.bottomBar").first().waitFor();
    if (tab.id === "mcp") {
      const identityMetrics = await page.evaluate(() => ({
        rowIds: Array.from(document.querySelectorAll(".dataTableFrozenPane .dataRow[data-row-id]"), (node) => node.dataset.rowId),
        selectedRows: document.querySelectorAll(".dataTableFrozenPane .dataRow.rowSelected").length,
        scopes: Array.from(document.querySelectorAll(".dataTableScrollPane [data-column='scope']"), (node) => node.textContent).slice(0, 2),
      }));
      check(
        tab.id,
        "bug-mcp-row-identity",
        new Set(identityMetrics.rowIds).size === identityMetrics.rowIds.length
          && identityMetrics.selectedRows === 1
          && new Set(identityMetrics.scopes).size === 2,
        `${new Set(identityMetrics.rowIds).size}/${identityMetrics.rowIds.length} unique row IDs; ${identityMetrics.selectedRows} selected; scopes ${identityMetrics.scopes.join(", ")}`,
      );
    }
    const align = await page.evaluate(() => {
      const round = (value) => Math.round(value * 100) / 100;
      const rowCheckbox = document.querySelector('.dataRow.rowSelected .rowSelection');
      const barCheckbox = document.querySelector('.actionBar.bottomBar .selectionCheckbox');
      const rowEl = document.querySelector('.dataRow.rowSelected');
      const cbRect = rowCheckbox?.getBoundingClientRect();
      const rowRect = rowEl?.getBoundingClientRect();
      return {
        rowLeft: cbRect ? round(cbRect.left) : null,
        barLeft: barCheckbox ? round(barCheckbox.getBoundingClientRect().left) : null,
        checkboxCenterY: cbRect ? round(cbRect.top + cbRect.height / 2) : null,
        rowCenterY: rowRect ? round(rowRect.top + rowRect.height / 2) : null,
      };
    });
    check(
      tab.id,
      "req2-align",
      align.rowLeft !== null && align.barLeft !== null && Math.abs(align.rowLeft - align.barLeft) <= TOLERANCE,
      `row checkbox left ${align.rowLeft} vs bar checkbox left ${align.barLeft}`,
    );
    check(
      tab.id,
      "req2-vcenter",
      align.checkboxCenterY !== null && align.rowCenterY !== null && Math.abs(align.checkboxCenterY - align.rowCenterY) <= TOLERANCE,
      `row checkbox center-y ${align.checkboxCenterY} vs row center-y ${align.rowCenterY}`,
    );

    // --- req4: action bar padding + height ------------------------------------
    // The outer bar owns the page inset; the visible surface owns the bar padding.
    const barMetrics = await page.locator(".actionBar.bottomBar .actionBarSurface").first().evaluate((node) => {
      const style = getComputedStyle(node);
      const checkbox = node.querySelector(".selectionCheckbox");
      const box = node.getBoundingClientRect();
      const checkboxBox = checkbox?.getBoundingClientRect();
      return {
        padTop: parseFloat(style.paddingTop),
        padRight: parseFloat(style.paddingRight),
        padBottom: parseFloat(style.paddingBottom),
        padLeft: parseFloat(style.paddingLeft),
        borderTop: parseFloat(style.borderTopWidth),
        borderBottom: parseFloat(style.borderBottomWidth),
        surfaceRadius: parseFloat(style.borderTopLeftRadius),
        checkboxRadius: checkbox ? parseFloat(getComputedStyle(checkbox).borderTopLeftRadius) : 0,
        height: box.height,
        checkboxHeight: checkboxBox?.height ?? 0,
      };
    });
    const padValues = [barMetrics.padTop, barMetrics.padRight, barMetrics.padBottom, barMetrics.padLeft];
    const padSpread = Math.max(...padValues) - Math.min(...padValues);
    check(
      tab.id,
      "req4-pad",
      padSpread <= TOLERANCE,
      `top ${barMetrics.padTop}px right ${barMetrics.padRight}px bottom ${barMetrics.padBottom}px left ${barMetrics.padLeft}px`,
    );
    const expectedHeight =
      barMetrics.padTop + barMetrics.padBottom + barMetrics.checkboxHeight
      + barMetrics.borderTop + barMetrics.borderBottom;
    check(
      tab.id,
      "req4-height",
      Math.abs(barMetrics.height - expectedHeight) <= TOLERANCE,
      `bar height ${barMetrics.height}px vs pad+checkbox ${expectedHeight}px (checkbox ${barMetrics.checkboxHeight}px)`,
    );
    check(
      tab.id,
      "req4-corner-center",
      Math.abs(barMetrics.surfaceRadius - (barMetrics.checkboxRadius + barMetrics.padTop)) <= TOLERANCE,
      `surface radius ${barMetrics.surfaceRadius}px vs checkbox radius + pad ${barMetrics.checkboxRadius + barMetrics.padTop}px`,
    );
    const actionButtonShadows = await page.locator(".actionBar.bottomBar .actionBarActions > button").evaluateAll((buttons) => (
      buttons.map((button) => getComputedStyle(button).boxShadow)
    ));
    check(
      tab.id,
      "req4-action-button-shadow",
      actionButtonShadows.every((shadow) => shadow === "none"),
      `idle action button shadows ${actionButtonShadows.join(", ") || "none"}`,
    );

    const insetMetrics = await page.evaluate(() => {
      const round = (value) => Math.round(value * 100) / 100;
      const readVarPx = (name) => {
        const probe = document.createElement("div");
        probe.style.position = "absolute";
        probe.style.visibility = "hidden";
        probe.style.width = `var(${name})`;
        document.body.appendChild(probe);
        const px = parseFloat(getComputedStyle(probe).width);
        probe.remove();
        return px;
      };
      const bar = document.querySelector(".actionBar.bottomBar");
      const container = bar?.closest(".content, .sessionListBody");
      if (!container || !bar) return { missing: true };
      const containerRect = container.getBoundingClientRect();
      const barRect = bar.getBoundingClientRect();
      return {
        insetLeft: round(barRect.left - containerRect.left),
        insetRight: round(containerRect.right - barRect.right),
        insetBottom: round(containerRect.bottom - barRect.bottom),
        expectedLeft: readVarPx("--data-table-bottom-bar-outer-inset-left"),
        expectedRight: readVarPx("--data-table-bottom-bar-outer-inset-right"),
        expectedBottom: readVarPx("--data-table-bottom-bar-outer-inset-bottom"),
      };
    });
    check(
      tab.id,
      "req4-inset-left",
      insetMetrics.missing !== true
        && Math.abs(insetMetrics.insetLeft - insetMetrics.expectedLeft) <= TOLERANCE,
      `bar left inset ${insetMetrics.insetLeft}px vs ${insetMetrics.expectedLeft}px`,
    );
    check(
      tab.id,
      "req4-inset-right",
      insetMetrics.missing !== true
        && Math.abs(insetMetrics.insetRight - insetMetrics.expectedRight) <= TOLERANCE,
      `bar right inset ${insetMetrics.insetRight}px vs ${insetMetrics.expectedRight}px`,
    );
    check(
      tab.id,
      "req4-inset-bottom",
      insetMetrics.missing !== true
        && Math.abs(insetMetrics.insetBottom - insetMetrics.expectedBottom) <= TOLERANCE,
      `bar bottom inset ${insetMetrics.insetBottom}px vs ${insetMetrics.expectedBottom}px`,
    );

    const checkboxMetrics = await page.evaluate(() => {
      const round = (value) => Math.round(value * 100) / 100;
      const bar = document.querySelector(".actionBar.bottomBar .actionBarSurface");
      const checkbox = bar?.querySelector(".selectionCheckbox");
      const label = bar?.querySelector(".actionBarSelectionSummary > span");
      if (!bar || !checkbox || !label) return { missing: true };
      const barStyle = getComputedStyle(bar);
      const barRect = bar.getBoundingClientRect();
      const checkboxRect = checkbox.getBoundingClientRect();
      const labelRect = label.getBoundingClientRect();
      const borderTop = parseFloat(barStyle.borderTopWidth);
      const borderLeft = parseFloat(barStyle.borderLeftWidth);
      const borderBottom = parseFloat(barStyle.borderBottomWidth);
      const pad = parseFloat(barStyle.paddingTop);
      return {
        pad,
        top: round(checkboxRect.top - barRect.top - borderTop),
        left: round(checkboxRect.left - barRect.left - borderLeft),
        bottom: round(barRect.bottom - checkboxRect.bottom - borderBottom),
        labelGap: round(labelRect.left - checkboxRect.right),
      };
    });
    check(
      tab.id,
      "req4-checkbox-inset",
      checkboxMetrics.missing !== true
        && Math.abs(checkboxMetrics.top - checkboxMetrics.pad) <= TOLERANCE
        && Math.abs(checkboxMetrics.left - checkboxMetrics.pad) <= TOLERANCE
        && Math.abs(checkboxMetrics.bottom - checkboxMetrics.pad) <= TOLERANCE,
      `top ${checkboxMetrics.top}px left ${checkboxMetrics.left}px bottom ${checkboxMetrics.bottom}px vs pad ${checkboxMetrics.pad}px`,
    );
    check(
      tab.id,
      "req4-checkbox-label-gap",
      checkboxMetrics.missing !== true
        && Math.abs(checkboxMetrics.labelGap - checkboxMetrics.pad) <= TOLERANCE,
      `checkbox-to-label gap ${checkboxMetrics.labelGap}px vs pad ${checkboxMetrics.pad}px`,
    );

    await runReq8TabChecks(page, tab);
    await runFrozenCapabilityChecks(page, tab);
    await runFrozenBugSmokeChecks(page, tab);
    if (tab.id === "sessions" && !frozenOnly) await runSessionLocatorChecks(page);

    // The next tab mounts a fresh view component, so selection does not carry
    // over; no explicit reset needed (overlays are dismissed via Escape above).
  }

  if (!frozenOnly) {
    writeStdout("\n== Overview alignment ==");
    await navigateToPage(page, "Overview", "Overview");
    await page.locator(".overviewPage").waitFor();
    await runOverviewChecks(page);
  }

  if (!frozenOnly) {
    for (const pageSpec of [
      { id: "config", nav: "Configs", heading: "Configs", compact: true, ready: ".configListPane" },
      { id: "settings", nav: "Settings", heading: "Settings", compact: false, ready: ".settingsShell" },
    ]) {
      writeStdout(`\n== ${pageSpec.heading} navigation smoke ==`);
      await page.keyboard.press("Escape").catch(() => {});
      await navigateToPage(page, pageSpec.nav, pageSpec.heading);
      await page.locator(pageSpec.ready).waitFor();
      await runPageHeaderChecks(page, pageSpec.id, pageSpec.heading, pageSpec.compact);
    }
  }

  const mockDiagnostics = await page.evaluate(() => window.__alignmentMockDiagnostics?.() ?? { unhandledCommands: [] });
  for (const command of new Set(mockDiagnostics.unhandledCommands)) {
    check("runtime", "mock-command-covered", false, `unhandled Tauri command ${command}`);
  }
  for (const error of runtimePageErrors) {
    check("runtime", "pageerror", false, error);
  }

  writeStdout("\n----------------------------------------");
  if (failures.length) {
    writeStdout(`alignment e2e: ${failures.length} failure(s)`);
    for (const failure of failures) writeStdout(`  - ${failure}`);
    process.exitCode = 1;
  } else {
    writeStdout(frozenOnly
      ? "frozen e2e ok — frozen capability checks pass"
      : "alignment e2e ok — all tabs pass req1/req2/req3/req4/req5/req6/req7/req8");
  }
} finally {
  await cleanup();
}
