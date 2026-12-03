import { ruleAgents, ruleHasGlobalSource, ruleKinds } from "./rules.ts";
import { ColumnDataType, type ColumnDef } from "../components/DataTable.types";
import { AgentBadge } from "../components/shared/AgentBadge.tsx";
import { AgentChips } from "../components/shared/AgentChips.tsx";
import { McpServerIcon } from "../components/shared/McpServerIcon.tsx";
import { Tooltip } from "../components/shared/Tooltip.tsx";
import { EMPTY_DISPLAY_VALUE, friendlyAgent, mcpDisplayName, mcpToolCount, scopeNameForValue } from "./index.ts";
import type { McpRecord, RuleRecord } from "./index.ts";

type AgentRow = { agent?: string | null };

export const agentColumn: ColumnDef<AgentRow> = {
  key: "agent",
  header: "Agent",
  label: "Agent",
  type: ColumnDataType.Enum,
  width: "78px",
  groupBy: (row) => friendlyAgent(row.agent),
  sortValue: (row) => friendlyAgent(row.agent).toLowerCase(),
  render: (row) => <AgentBadge agent={friendlyAgent(row.agent)} />,
};

export function ruleColumns<TRow>(
  getRule: (row: TRow) => RuleRecord,
  onManageLocations: (rule: RuleRecord) => void,
): ColumnDef<TRow>[] {
  return [
    {
      key: "agents",
      header: "Agents",
      type: ColumnDataType.Enum,
      width: "96px",
      sortable: true,
      groupBy: (row) => ruleAgents(getRule(row)).join(", "),
      sortValue: (row) => ruleAgents(getRule(row)).map(friendlyAgent).join(",").toLowerCase(),
      render: (row) => {
        const rule = getRule(row);
        return (
          <AgentChips
            agents={ruleAgents(rule)}
            onAgentClick={ruleHasGlobalSource(rule) ? () => onManageLocations(rule) : undefined}
          />
        );
      },
    },
    {
      key: "kind",
      header: "Kind",
      type: ColumnDataType.Enum,
      width: "96px",
      sortable: true,
      groupBy: (row) => ruleKinds(getRule(row)),
      sortValue: (row) => ruleKinds(getRule(row)).toLowerCase(),
      value: (row) => ruleKinds(getRule(row)),
    },
  ];
}

type McpRow = McpRecord;

export const mcpColumns: ColumnDef<McpRow>[] = [
  {
    key: "name",
    header: "MCP server",
    label: "MCP server",
    type: ColumnDataType.Text,
    width: "var(--data-freeze-column-width, 220px)",
    sticky: true,
    sortValue: (row) => row.name.toLowerCase(),
    title: (row) => row.server_description?.trim() || undefined,
    render: (row) => {
      const title = mcpDisplayName(row);
      return (
        <Tooltip content={row.server_description?.trim() || undefined} onlyWhenTruncated>
          <span className="mcpNameCell">
            <McpServerIcon icons={row.icons} />
            <span className="mcpNameCopy">
              <span className="dataCellTitleLine">
                <span className="dataCellTitle">{title}</span>
              </span>
              <span className="dataCellSubLine">
                <span className="dataCellSub">{row.server_description?.trim() || EMPTY_DISPLAY_VALUE}</span>
              </span>
            </span>
          </span>
        </Tooltip>
      );
    },
  },
  { ...agentColumn },
  {
    key: "tools",
    header: "Tools",
    label: "Tools",
    type: ColumnDataType.Text,
    width: "72px",
    sortValue: (row) => row.tools.length,
    value: (row) => mcpToolCount(row) ?? EMPTY_DISPLAY_VALUE,
    title: (row) => row.probe_error || undefined,
  },
  {
    key: "scope",
    header: "Scope",
    label: "Scope",
    type: ColumnDataType.Enum,
    width: "180px",
    sortValue: (row) => scopeNameForValue(row.scope).toLowerCase(),
    groupBy: (row) => scopeNameForValue(row.scope),
    value: (row) => scopeNameForValue(row.scope),
  },
  {
    key: "transport",
    header: "Transport",
    label: "Transport",
    type: ColumnDataType.Enum,
    width: "120px",
    sortValue: (row) => row.transport.toLowerCase(),
  },
];
