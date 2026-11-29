import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { TaskContextMenu } from "./TaskContextMenu";

const mocks = vi.hoisted(() => {
  const state: { selectedTaskId: string | null; setSelectedTaskId: (id: string | null) => void } = {
    selectedTaskId: null,
    setSelectedTaskId: vi.fn(),
  };
  const useAppStore = ((selector: (s: typeof state) => unknown) =>
    selector ? selector(state) : state) as never;
  (useAppStore as unknown as { getState: () => typeof state }).getState = () => state;
  return {
    createTask: vi.fn().mockResolvedValue({ id: "new" }),
    updateTask: vi.fn().mockResolvedValue({}),
    deleteTask: vi.fn().mockResolvedValue(undefined),
    restoreTask: vi.fn().mockResolvedValue(undefined),
    fetchTasks: vi.fn().mockResolvedValue(undefined),
    showToast: vi.fn(),
    addNoteWithContent: vi.fn(),
    open: vi.fn(),
    openNotesWindow: vi.fn(),
    useUiModule: vi.fn(() => true),
    useAppStore,
  };
});

vi.mock("@/hooks/useTasks", () => ({
  useTasks: () => ({
    tasks: [],
    fetchTasks: mocks.fetchTasks,
    createTask: mocks.createTask,
    updateTask: mocks.updateTask,
    deleteTask: mocks.deleteTask,
    restoreTask: mocks.restoreTask,
  }),
}));

vi.mock("@/lib/toast-context", () => ({
  useToast: () => ({ showToast: mocks.showToast }),
}));

vi.mock("@/components/sticky/StickyNoteBoard", () => ({
  useStickyBoard: () => ({ addNoteWithContent: mocks.addNoteWithContent, open: mocks.open }),
}));

vi.mock("@/stores/app-store", () => ({
  useAppStore: mocks.useAppStore,
}));

vi.mock("@/lib/ui-module-registry", () => ({
  useUiModule: mocks.useUiModule,
}));

vi.mock("@/lib/use-local-bool", () => ({
  useLocalBool: () => false,
}));

vi.mock("@/lib/notes", () => ({
  openNotesWindow: mocks.openNotesWindow,
}));

vi.mock("@/lib/api", () => ({
  api: { get: vi.fn(), post: vi.fn(), patch: vi.fn(), delete: vi.fn() },
}));

const task = {
  id: "t1",
  title: "My task",
  description: "desc",
  status: "todo",
  priority: 2,
  start_date: null,
  due_date: null,
  estimated_minutes: null,
  tags: [{ id: "tag1", name: "work", color: "#f00" }],
} as never;

describe("TaskContextMenu - task menu", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.useUiModule.mockReturnValue(true);
  });

  function renderTaskMenu() {
    const onClose = vi.fn();
    const onNewTask = vi.fn();
    render(
      <TaskContextMenu menu={{ kind: "task", task }} onClose={onClose} onNewTask={onNewTask} />
    );
    return { onClose, onNewTask };
  }

  it("renders the full task menu item set", () => {
    renderTaskMenu();
    expect(screen.getByText("Edit task")).toBeInTheDocument();
    expect(screen.getByText("Mark complete")).toBeInTheDocument();
    expect(screen.getByText("Duplicate")).toBeInTheDocument();
    expect(screen.getByText("Add as sticky note")).toBeInTheDocument();
    expect(screen.getByText("Break down into subtasks (AI)")).toBeInTheDocument();
    expect(screen.getByText("Delete task")).toBeInTheDocument();
    expect(screen.getByRole("group", { name: "Priority" })).toBeInTheDocument();
  });

  it("sets priority from the menu and closes immediately", () => {
    const { onClose } = renderTaskMenu();

    fireEvent.click(screen.getByRole("menuitemradio", { name: "High" }));

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(mocks.updateTask).toHaveBeenCalledWith("t1", { priority: 1 });
  });

  it("cycles the current priority when its pill is pressed again", () => {
    const { onClose } = renderTaskMenu();

    fireEvent.click(screen.getByRole("menuitemradio", { name: "Medium" }));

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(mocks.updateTask).toHaveBeenCalledWith("t1", { priority: 1 });
  });

  it("duplicate calls createTask with the clone payload", () => {
    renderTaskMenu();
    fireEvent.click(screen.getByText("Duplicate"));
    expect(mocks.createTask).toHaveBeenCalledWith({
      title: "My task",
      description: "desc",
      start_date: null,
      due_date: null,
      priority: 2,
      estimated_minutes: null,
      tag_ids: ["tag1"],
      list_id: undefined,
    });
  });

  // Regression: the menu used to close only after the request resolved, so it
  // hung over the timeline for the whole round trip after a click.
  it("dismisses the menu on the same tick as the action, not after the request", () => {
    mocks.updateTask.mockReturnValue(new Promise(() => {}));
    const { onClose } = renderTaskMenu();

    fireEvent.click(screen.getByText("Mark complete"));

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(mocks.updateTask).toHaveBeenCalledWith("t1", { status: "done" });
  });

  it("dismisses the menu before the duplicate request resolves", () => {
    mocks.createTask.mockReturnValue(new Promise(() => {}));
    const { onClose } = renderTaskMenu();

    fireEvent.click(screen.getByText("Duplicate"));

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(mocks.createTask).toHaveBeenCalled();
  });

  it("delete fires immediately and offers an Undo toast with restore", async () => {
    renderTaskMenu();
    fireEvent.click(screen.getByText("Delete task"));
    expect(mocks.deleteTask).toHaveBeenCalledWith("t1");
    await waitFor(() =>
      expect(mocks.showToast).toHaveBeenCalledWith(
        "Task moved to Trash",
        "info",
        expect.objectContaining({ label: "Undo" })
      )
    );
    const action = mocks.showToast.mock.calls[0][2];
    action.onClick();
    expect(mocks.restoreTask).toHaveBeenCalledWith("t1");
  });

  it("hides Add as sticky note when the stickyNotes module is off", () => {
    mocks.useUiModule.mockReturnValue(false);
    renderTaskMenu();
    expect(screen.queryByText("Add as sticky note")).not.toBeInTheDocument();
  });

  it("adds the task as a sticky note when clicked", () => {
    renderTaskMenu();
    fireEvent.click(screen.getByText("Add as sticky note"));
    expect(mocks.addNoteWithContent).toHaveBeenCalledWith("My task", "desc");
  });
});

describe("TaskContextMenu - empty-area menu", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("labels a day-scoped New task and forwards the day", () => {
    const onNewTask = vi.fn();
    render(
      <TaskContextMenu menu={{ kind: "empty", day: "2026-08-15" }} onClose={vi.fn()} onNewTask={onNewTask} />
    );
    const item = screen.getByText(/New task/);
    expect(item.textContent).toContain("15/08");
    fireEvent.click(item);
    expect(onNewTask).toHaveBeenCalledWith({ day: "2026-08-15" });
  });

  it("labels a section-scoped New task and forwards the section", () => {
    const onNewTask = vi.fn();
    render(
      <TaskContextMenu
        menu={{ kind: "empty", section: { id: "sec-1", title: "In Progress" } }}
        onClose={vi.fn()}
        onNewTask={onNewTask}
      />
    );
    fireEvent.click(screen.getByText(/New task in In Progress/));
    expect(onNewTask).toHaveBeenCalledWith({ section: { id: "sec-1", title: "In Progress" } });
  });

  it("New note opens a sticky note", () => {
    render(
      <TaskContextMenu menu={{ kind: "empty" }} onClose={vi.fn()} onNewTask={vi.fn()} />
    );
    fireEvent.click(screen.getByText("New note"));
    expect(mocks.open).toHaveBeenCalled();
  });
});
