import { basename } from "./strings.ts";
import { scopeNameForValue } from "./projects.ts";

export type RuleSource = {
  agent: string;
  kind: string;
  scope: string;
  path: string;
};

export type RuleRecord = {
  resolved_path: string;
  sources: RuleSource[];
  sha256: string;
};

export function ruleHasGlobalSource(rule: RuleRecord): boolean {
  return rule.sources.some((source) => source.scope === "global");
}

export function ruleAgents(rule: RuleRecord, path?: string): string[] {
  const sources = path ? rule.sources.filter((source) => source.path === path) : rule.sources;
  return [...new Set(sources.map((source) => source.agent))].sort();
}

export function ruleKinds(rule: RuleRecord): string {
  return [...new Set(rule.sources.map((source) => source.kind))].join(", ");
}

export function ruleScopes(rule: RuleRecord): string {
  return [...new Set(rule.sources.map((source) => scopeNameForValue(source.scope)))].join(", ");
}

export function ruleTitle(rule: RuleRecord | null | undefined): string {
  const source = rule?.sources.find((entry) => entry.path === rule.resolved_path) ?? rule?.sources[0];
  return basename(source?.path ?? "");
}

export function ruleKey(rule: RuleRecord): string {
  return rule.resolved_path;
}

export function ruleSourcePaths(rule: RuleRecord): string[] {
  return [...new Set(rule.sources.map((source) => source.path))];
}

function nonemptyString(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0;
}

function isRuleSource(value: unknown): value is RuleSource {
  if (!value || typeof value !== "object") return false;
  const source = value as Partial<RuleSource>;
  return nonemptyString(source.agent) && nonemptyString(source.kind)
    && nonemptyString(source.scope) && nonemptyString(source.path);
}

export function normalizeRule(rule: Record<string, unknown>): RuleRecord | undefined {
  const { resolved_path, sha256, sources } = rule;
  if (!nonemptyString(resolved_path) || !nonemptyString(sha256)
    || !Array.isArray(sources) || !sources.length || !sources.every(isRuleSource)) return undefined;
  return { resolved_path, sha256, sources };
}

export function ruleSearchText(rule: RuleRecord): string {
  return [rule.resolved_path, ...rule.sources.flatMap(({ agent, kind, scope, path }) => [agent, kind, scope, path])]
    .join(" ")
    .toLowerCase();
}
