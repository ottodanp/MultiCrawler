import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { API_METHODS, COMMAND_NAMES } from "@/lib/ipc/api";
import { dtoFixtures, eventFixtures } from "@/lib/ipc/fixtures";

function findContractPath(): string {
  const candidates = [
    path.resolve(process.cwd(), "../docs/architecture/stage-contracts.md"),
    path.resolve(process.cwd(), "docs/architecture/stage-contracts.md"),
  ];
  const found = candidates.find((candidate) => existsSync(candidate));
  if (!found) {
    throw new Error("Could not locate docs/architecture/stage-contracts.md");
  }
  return found;
}

const contract = readFileSync(findContractPath(), "utf8");

function section(markdown: string, heading: string): string {
  const start = markdown.indexOf(heading);
  if (start < 0) {
    throw new Error(`Missing contract section: ${heading}`);
  }
  const after = markdown.slice(start + heading.length);
  const nextHeading = after.search(/\r?\n#{2,3} /);
  return nextHeading === -1 ? after : after.slice(0, nextHeading);
}

function stripParentheticals(input: string): string {
  let result = "";
  let depth = 0;
  for (const char of input) {
    if (char === "(") {
      depth += 1;
      continue;
    }
    if (char === ")") {
      if (depth > 0) {
        depth -= 1;
      }
      continue;
    }
    if (depth === 0) {
      result += char;
    }
  }
  return result;
}

function backtickTokens(input: string): string[] {
  return [...input.matchAll(/`([^`]+)`/g)].map((match) => match[1]);
}

function normalizeFieldToken(token: string): string {
  return token.split(":")[0].trim().replace(/\[\]$/, "");
}

function parseDtoFields(markdown: string): Map<string, string[]> {
  const result = new Map<string, string[]>();
  const sectionText = section(markdown, "### DTO Reference (v1)");
  for (const line of sectionText.split(/\r?\n/)) {
    if (!line.startsWith("|")) {
      continue;
    }
    const match = /^\|\s*`([^`]+)`\s*\|\s*(.*)\|\s*$/.exec(line);
    if (!match) {
      continue;
    }
    const [, dtoName, fieldCell] = match;
    if (dtoName === "DTO") {
      continue;
    }
    if (dtoName === "SiteInput") {
      // The contract describes SiteInput in prose: optional site_id, name,
      // root_url, plus every per-run config field in SiteSummary except the
      // backend-computed domain/slug and timestamps.
      continue;
    }
    const fields = backtickTokens(stripParentheticals(fieldCell)).map(
      normalizeFieldToken,
    );
    result.set(dtoName, fields);
  }

  const summaryFields = result.get("SiteSummary");
  if (!summaryFields) {
    throw new Error("Contract DTO Reference is missing SiteSummary");
  }
  const excludedFromInput = new Set([
    "registrable_domain",
    "slug",
    "created_at",
    "updated_at",
  ]);
  result.set(
    "SiteInput",
    summaryFields.filter((field) => !excludedFromInput.has(field)),
  );
  return result;
}

// f5fd870 adds live RunProgress telemetry fields and states that progress
// events report live values; they are additive optional event payload fields.
const RUN_PROGRESS_TELEMETRY_FIELDS = [
  "in_flight_requests",
  "downloaded_bytes",
  "uploaded_bytes",
];

function parseEventFields(markdown: string): Map<string, string[]> {
  const result = new Map<string, string[]>();
  const sectionText = section(markdown, "### Stream Events");
  for (const line of sectionText.split(/\r?\n/)) {
    if (!line.startsWith("|")) {
      continue;
    }
    const match = /^\|\s*\d+\s*\|\s*`([^`]+)`\s*\|\s*(.*)\|\s*$/.exec(line);
    if (!match) {
      continue;
    }
    const [, eventName, fieldCell] = match;
    const withoutSubset = stripParentheticals(fieldCell).split(" subset of ")[0] ?? "";
    const withoutTrailingNote = withoutSubset.split(";")[0] ?? "";
    const fields = backtickTokens(withoutTrailingNote).map(normalizeFieldToken);
    if (eventName === "run_progress") {
      fields.push(...RUN_PROGRESS_TELEMETRY_FIELDS);
    }
    result.set(eventName, fields);
  }
  return result;
}

function parseContractCommands(markdown: string): string[] {
  const commands: string[] = [];
  const sectionText = section(markdown, "### Commands");
  for (const line of sectionText.split(/\r?\n/)) {
    if (!line.startsWith("|")) {
      continue;
    }
    const cells = line
      .split("|")
      .slice(1, -1)
      .map((cell) => cell.trim());
    if (cells.length < 3 || !/^\d+$/.test(cells[0])) {
      continue;
    }
    for (const token of backtickTokens(cells[1])) {
      if (/^[a-z_]+$/.test(token)) {
        commands.push(token);
      }
    }
  }
  return commands;
}

describe("stage contract parity", () => {
  it("covers every DTO in the DTO Reference (v1) table with exact fields", () => {
    const dtoFields = parseDtoFields(contract);
    expect(dtoFields.size).toBeGreaterThanOrEqual(16);
    expect([...dtoFields.keys()].sort()).toEqual(
      Object.keys(dtoFixtures).sort(),
    );

    for (const [dtoName, contractFields] of dtoFields) {
      const fixture = dtoFixtures[dtoName as keyof typeof dtoFixtures] as Record<
        string,
        unknown
      >;
      expect(Object.keys(fixture).sort(), `${dtoName} fixture fields`).toEqual(
        [...contractFields].sort(),
      );
    }
  });

  it("covers every stream event and payload field from the contract", () => {
    const eventFields = parseEventFields(contract);
    expect([...eventFields.keys()].sort()).toEqual(
      Object.keys(eventFixtures).sort(),
    );

    for (const [eventName, contractFields] of eventFields) {
      const fixture = eventFixtures[
        eventName as keyof typeof eventFixtures
      ] as Record<string, unknown>;
      const fixtureFields = Object.keys(fixture).filter((key) => key !== "type");
      expect(fixtureFields.sort(), `${eventName} payload fields`).toEqual(
        [...contractFields].sort(),
      );
      expect(fixture.type).toBe(eventName);
    }
  });

  it("represents every contract command in COMMAND_NAMES and the API surface", () => {
    const contractCommands = parseContractCommands(contract);
    expect(contractCommands.length).toBeGreaterThanOrEqual(16);
    expect([...COMMAND_NAMES]).toEqual(contractCommands);
    expect(API_METHODS.length).toBe(COMMAND_NAMES.length);
    expect(new Set(COMMAND_NAMES).size).toBe(COMMAND_NAMES.length);
    expect(new Set(API_METHODS).size).toBe(API_METHODS.length);
  });
});
