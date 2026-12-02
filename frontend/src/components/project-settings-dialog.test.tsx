import { fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { beforeEach, expect, it, vi } from "vitest";
import { ProjectSettingsDialog } from "./project-settings-dialog";
import { WORKTREE_SETUP_CHANGED, type WorktreeSetupStatus } from "../lib/worktreeSetup";

const mockInvoke = vi.fn();
const mockListen = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => mockInvoke(...args) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: (...args: unknown[]) => mockListen(...args) }));
vi.mock("../stores/projectStore", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../stores/projectStore")>()),
  upsertProject: vi.fn(),
}));

const project = {
  slug: "demo",
  name: "Demo",
  color: "#aabbcc",
  sigil: "Δ",
  rootPath: "/demo",
  inRepoSettings: false,
  hasRaumToml: false,
  hidden: false,
};

const effective = {
  ...project,
  hydration: { copy: [], symlink: [] },
  hydrationFromRepository: false,
  worktreeFromRepository: false,
  worktree: {
    pathStrategy: "nested",
    pathPattern: ".raum/{branch}",
    branchPrefixMode: "none",
    branchPrefixCustom: null,
    hooks: { preCreate: null, postCreate: null, timeoutSecs: 60 },
  },
};

function mockCommands(setup: WorktreeSetupStatus | null = null, config = effective) {
  mockInvoke.mockImplementation(async (command: string) => {
    switch (command) {
      case "project_config_effective":
        return config;
      case "worktree_setup_status":
        return setup ? { ...setup } : null;
      case "project_update":
        return project;
      default:
        return null;
    }
  });
}

beforeEach(() => {
  mockInvoke.mockReset();
  mockListen.mockReset();
  mockListen.mockResolvedValue(() => undefined);
});

it.each([false, true])(
  "preserves a concurrently activated hook only when untouched (%s)",
  async (edit) => {
    const setup: WorktreeSetupStatus = {
      state: "running",
      script: null,
      scriptPath: "/config/worktree-setup.sh",
      harness: "Codex",
      message: null,
      ownHook: null,
      needsSetup: [".venv"],
    };
    let setupChanged: ((event: { payload: { slug: string } }) => void) | undefined;
    mockListen.mockImplementation((event, callback) => {
      if (event === WORKTREE_SETUP_CHANGED) setupChanged = callback;
      return Promise.resolve(() => undefined);
    });
    mockCommands(setup);

    render(() => <ProjectSettingsDialog open project={project} onClose={() => undefined} />);
    await screen.findByText(/Codex is reading the project/);
    setup.state = "active";
    setup.script = "uv sync --frozen";
    setupChanged?.({ payload: { slug: project.slug } });
    await screen.findByText("View script");

    fireEvent.click(screen.getByText("Custom hooks"));
    const hook = screen.getByPlaceholderText("scripts/post-worktree.sh");
    expect(hook).toHaveValue(setup.scriptPath);
    const path = "scripts/custom-setup.sh";
    if (edit) fireEvent.input(hook, { target: { value: path } });
    else
      fireEvent.input(screen.getByLabelText("Pre-create"), { target: { value: "scripts/pre.sh" } });
    fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("project_update", {
        update: expect.objectContaining({
          preservePostCreateHook: !edit,
          worktree: expect.objectContaining({
            hooks: expect.objectContaining({ postCreate: edit ? path : setup.scriptPath }),
          }),
        }),
      }),
    );
  },
);

it("keeps the file rules collapsed and only sends the settings that were edited", async () => {
  mockCommands();
  render(() => <ProjectSettingsDialog open project={project} onClose={() => undefined} />);

  await screen.findByText("Automatic copying");
  expect(screen.getByLabelText("Copying mode")).not.toBeVisible();
  expect(mockInvoke.mock.calls.map(([command]) => command)).toEqual([
    "project_config_effective",
    "worktree_setup_status",
  ]);
  fireEvent.click(screen.getByText("Path rules"));
  fireEvent.change(screen.getByLabelText("Copying mode"), { target: { value: "manual" } });
  fireEvent.input(screen.getByLabelText("Project-relative path"), {
    target: { value: "./.cache/" },
  });
  fireEvent.change(screen.getByLabelText("Path action"), { target: { value: "symlink" } });
  fireEvent.submit(screen.getByRole("button", { name: "Add rule" }).closest("form")!);
  expect(screen.getByRole("button", { name: "Remove symlink rule for .cache" })).toBeVisible();

  fireEvent.click(screen.getByRole("button", { name: "Appearance" }));
  fireEvent.input(screen.getByLabelText("Hex"), { target: { value: "#123456" } });
  fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
  await waitFor(() =>
    expect(mockInvoke).toHaveBeenCalledWith("project_update", {
      update: {
        slug: project.slug,
        color: "#123456",
        hydration: { mode: "manual", copy: [], symlink: [".cache"], exclude: [] },
      },
    }),
  );
});

it("identifies repository-owned rules and keeps them out of an appearance save", async () => {
  mockCommands(null, { ...effective, hydrationFromRepository: true });
  render(() => <ProjectSettingsDialog open project={project} onClose={() => undefined} />);

  fireEvent.click(await screen.findByText("Path rules"));
  expect(screen.getByText("Managed by .raum.toml.")).toBeVisible();
  expect(screen.getByLabelText("Copying mode")).toBeDisabled();
  expect(screen.queryByRole("button", { name: "Add rule" })).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "Appearance" }));
  fireEvent.click(screen.getByRole("button", { name: "Color #22d3ee" }));
  fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
  await waitFor(() =>
    expect(mockInvoke).toHaveBeenCalledWith("project_update", {
      update: { slug: project.slug, color: "#22d3ee" },
    }),
  );
});
