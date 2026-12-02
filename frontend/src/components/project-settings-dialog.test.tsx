import { fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { expect, it, vi } from "vitest";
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
    mockInvoke.mockReset();
    mockInvoke.mockImplementation(async (command: string) => {
      switch (command) {
        case "project_config_effective":
          return {
            ...project,
            hydration: { mode: "auto", copy: [], symlink: [], exclude: [] },
            worktree: {
              pathStrategy: "nested",
              pathPattern: ".raum/{branch}",
              branchPrefixMode: "none",
              branchPrefixCustom: null,
              hooks: { preCreate: null, postCreate: null, timeoutSecs: 60 },
            },
          };
        case "worktree_setup_status":
          return { ...setup };
        case "project_list_gitignored":
          return [];
        case "project_update":
          return project;
        default:
          return null;
      }
    });

    render(() => <ProjectSettingsDialog open project={project} onClose={() => undefined} />);
    await screen.findByText(/Codex is reading the project/);
    setup.state = "active";
    setup.script = "uv sync --frozen";
    setupChanged?.({ payload: { slug: project.slug } });
    await screen.findByTestId("worktree-setup-script");

    const hook = screen.getByPlaceholderText("scripts/post-worktree.sh");
    const path = "scripts/custom-setup.sh";
    if (edit) fireEvent.input(hook, { target: { value: path } });
    fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("project_update", {
        update: expect.objectContaining({
          preservePostCreateHook: !edit,
          worktree: expect.objectContaining({
            hooks: expect.objectContaining({ postCreate: edit ? path : null }),
          }),
        }),
      }),
    );
  },
);
