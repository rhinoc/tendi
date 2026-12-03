import assert from "node:assert/strict";
import test, { mock } from "node:test";

import { ProjectScopeFilter, type ProjectSummary } from "../src/lib/projects.ts";
import type { CatalogView } from "../src/controllers/catalog-controller.ts";

if (typeof mock.module !== "function") {
  test("project scope filter tests require Node module mocks", { skip: "run with --experimental-test-module-mocks" }, () => {});
} else {
  mock.module("../src/lib/agent/index.ts", {
    namedExports: { agentDefinition: () => undefined },
  });
  mock.module("../src/lib/agent/catalog.ts", {
    namedExports: { agentIcons: {} },
  });
  mock.module("../src/lib/skills.ts", {
    namedExports: { normalizeSkill: () => undefined },
  });

  const { selectProjectScopeView } = await import("../src/controllers/catalog-controller.ts");
  type NormalizedSkill = CatalogView["skills"][number];

const projects: ProjectSummary[] = [{ id: "demo", name: "demo", rootPath: "/repo" }];

function skill(id: string, scope: string): NormalizedSkill {
  return {
    id,
    section: "Local",
    name: id,
    description: "",
    tags: [],
    dependencies: [],
    dependents: [],
    dependencyIds: [],
    dependentIds: [],
    isWrapper: false,
    agents: ["Codex"],
    visibility: "Auto",
    isSystem: false,
    statusTone: "ok",
    source: "local",
    installTargets: [],
    trackingStatus: "local",
    updateAvailability: "unknown",
    paths: [{
      path: `/${id}/SKILL.md`,
      root: `/${id}`,
      scope,
      agent: "codex",
      install_target: `codex:${scope}`,
      source_kind: "local",
    }],
  };
}

const view: CatalogView = {
  agents: [],
  skills: [skill("global-skill", "global"), skill("project-skill", "project")],
  prompts: [],
  sessions: [],
  rules: [
    { resolved_path: "/global.md", sources: [{ agent: "codex", kind: "always", scope: "global", path: "/global.md" }], sha256: "global" },
    { resolved_path: "/repo/project.md", sources: [{ agent: "codex", kind: "always", scope: "project", path: "/repo/project.md" }], sha256: "project" },
  ],
  hooks: [
    { id: "global-hook", agent: "codex", event: "global", enabled: true, needs_review: false, path: "/global/hooks.json", trust_hash: "global" },
    { id: "project-hook", agent: "codex", event: "project", enabled: true, needs_review: false, path: "/repo/hooks.json", trust_hash: "project" },
  ],
  mcp: [
    { id: "global-mcp", agent: "codex", name: "global", scope: "global", transport: "stdio", enabled: true, status: "ready", path: "/global/mcp.json", trust_hash: "global" },
    { id: "project-mcp", agent: "codex", name: "project", scope: "demo", transport: "stdio", enabled: true, status: "ready", path: "/repo/mcp.json", trust_hash: "project" },
  ],
  sourceIndex: [],
};

test("all scope keeps the catalog view unchanged", () => {
  assert.equal(selectProjectScopeView(view, ProjectScopeFilter.All, projects), view);
});

test("global scope keeps only global catalog content", () => {
  const filtered = selectProjectScopeView(view, ProjectScopeFilter.Global, projects);
  assert.deepEqual(filtered.skills.map((item) => item.id), ["global-skill"]);
  assert.deepEqual(filtered.rules.map((item) => item.resolved_path), ["/global.md"]);
  assert.deepEqual(filtered.hooks.map((item) => item.path), ["/global/hooks.json"]);
  assert.deepEqual(filtered.mcp.map((item) => item.name), ["global"]);
});

test("project scope keeps only project catalog content", () => {
  const filtered = selectProjectScopeView(view, ProjectScopeFilter.Project, projects);
  assert.deepEqual(filtered.skills.map((item) => item.id), ["project-skill"]);
  assert.deepEqual(filtered.rules.map((item) => item.resolved_path), ["/repo/project.md"]);
  assert.deepEqual(filtered.hooks.map((item) => item.path), ["/repo/hooks.json"]);
  assert.deepEqual(filtered.mcp.map((item) => item.name), ["project"]);
});

test("matches agent and scope on the same entry of a linked rule", () => {
  const linkedRule = {
    ...view.rules[0],
    sources: [
      ...view.rules[0].sources,
      { agent: "antigravity", kind: "always", scope: "project", path: "/repo/linked.md" },
    ],
  };
  const linkedView = { ...view, rules: [linkedRule] };
  const codex = selectProjectScopeView(linkedView, ProjectScopeFilter.Project, projects, "codex");
  const gemini = selectProjectScopeView(linkedView, ProjectScopeFilter.Project, projects, "antigravity");
  assert.deepEqual(codex.rules, []);
  assert.deepEqual(gemini.rules, [linkedRule]);
});

}
