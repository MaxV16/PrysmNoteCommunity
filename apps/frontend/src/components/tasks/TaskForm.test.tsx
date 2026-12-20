import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";
import { TaskForm } from "./TaskForm";

const useAppStore = vi.fn(() => ({ tags: [], lists: [], activeListId: null }));

// Mock app-store
vi.mock("@/stores/app-store", () => ({
  useAppStore: (selector?: (state: any) => any) => {
    const state = useAppStore();
    return selector ? selector(state) : state;
  },
}));

vi.mock("@/lib/notifications", () => ({
  useNotificationPrefs: () => ({
    prefs: {
      inapp_reminders: true,
      reminder_time: "20:00",
      email_reminders: false,
      due_alerts: true,
      email_digest: false,
      push_enabled: false,
      sound: true,
    },
    update: vi.fn(),
    loaded: true,
  }),
  requestNotificationPermission: vi.fn().mockResolvedValue(true),
  subscribeToPush: vi.fn().mockResolvedValue(true),
  getDefaultReminderTime: () => "20:00",
}));

vi.mock("@/lib/toast-context", () => ({ useToast: () => ({ showToast: vi.fn() }) }));

beforeEach(() => {
  useAppStore.mockReturnValue({ tags: [], lists: [], activeListId: null });
  // ChipSelect opens a positioned popover; it stays closed while the trigger's
  // rect is 0x0, which is what jsdom reports for every element.
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
    width: 120,
    height: 32,
    top: 100,
    left: 20,
    right: 140,
    bottom: 132,
    x: 20,
    y: 100,
    toJSON: () => ({}),
  } as DOMRect);
});

function makeTask(overrides: Record<string, unknown> = {}): any {
  return {
    id: "t1",
    title: "Edit me",
    status: "todo",
    priority: 2,
    start_date: null,
    due_date: null,
    tags: [],
    ...overrides,
  };
}

describe("TaskForm", () => {
  const defaultProps = {
    onSubmit: vi.fn(),
    onCancel: vi.fn(),
  };

  it("shows the markdown toolbar for the description on create and edit", () => {
    const first = render(<TaskForm {...defaultProps} />);
    expect(screen.getByRole("toolbar", { name: "Formatting" })).toBeInTheDocument();
    first.unmount();

    render(<TaskForm {...defaultProps} initial={makeTask()} />);
    expect(screen.getByRole("toolbar", { name: "Formatting" })).toBeInTheDocument();
  });

  it("submits description formatting added from the toolbar", () => {
    const onSubmit = vi.fn();
    render(<TaskForm onSubmit={onSubmit} onCancel={vi.fn()} />);

    fireEvent.change(screen.getByPlaceholderText("What needs to be done?"), {
      target: { value: "Formatted task" },
    });
    const description = screen.getByPlaceholderText(
      /Add details/
    ) as HTMLTextAreaElement;
    description.setSelectionRange(0, 0);
    fireEvent.click(screen.getByRole("button", { name: "Bold" }));
    expect(description.value).toBe("**bold text**");

    fireEvent.click(screen.getByRole("button", { name: /create task/i }));
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ description: "**bold text**" })
    );
  });

  it("shows default 30 minutes for new tasks", () => {
    render(<TaskForm {...defaultProps} />);
    fireEvent.click(screen.getByRole("button", { name: /more options/i }));
    const minInput = screen.getByDisplayValue("30");
    expect(minInput).toBeInTheDocument();
  });

  it("does not set default 30 minutes when editing", () => {
    render(
      <TaskForm
        {...defaultProps}
        initial={{ id: "1", title: "Edit me", estimated_minutes: 45 } as any}
      />
    );
    expect(screen.getByDisplayValue("45")).toBeInTheDocument();
    expect(screen.queryByDisplayValue("30")).not.toBeInTheDocument();
  });

  it("recurrence presets dropdown includes all options", () => {
    render(<TaskForm {...defaultProps} />);
    fireEvent.click(screen.getByRole("button", { name: /more options/i }));
    const selects = screen.getAllByRole("combobox");
    // The 4th select is the recurrence one (after list, status, priority)
    const recurrenceSelect = selects[3];
    expect(recurrenceSelect).toBeInTheDocument();
    const options = Array.from(recurrenceSelect.querySelectorAll("option"));
    const labels = options.map((o) => o.textContent);
    expect(labels).toContain("None");
    expect(labels).toContain("Daily");
    expect(labels).toContain("Weekly");
    expect(labels).toContain("Custom");
  });

  it("submit calls onSubmit with title and default 30 minutes", () => {
    const onSubmit = vi.fn();
    render(<TaskForm onSubmit={onSubmit} onCancel={vi.fn()} />);

    const titleInput = screen.getByPlaceholderText("What needs to be done?");
    fireEvent.change(titleInput, { target: { value: "Test task" } });

    const submitBtn = screen.getByRole("button", { name: /create task/i });
    fireEvent.click(submitBtn);

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        title: "Test task",
        estimated_minutes: 30,
      })
    );
  });

  it("submits a scheduled reminder with the picked channels", () => {
    const onSubmit = vi.fn();
    render(<TaskForm onSubmit={onSubmit} onCancel={vi.fn()} />);

    fireEvent.change(screen.getByPlaceholderText("What needs to be done?"), {
      target: { value: "Reminder task" },
    });
    fireEvent.click(screen.getByTestId("task-reminder-toggle"));
    fireEvent.click(screen.getByTestId("task-reminder-channel-email"));
    fireEvent.click(screen.getByRole("button", { name: /create task/i }));

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        title: "Reminder task",
        reminder_enabled: true,
        reminder_at: expect.any(String),
        reminder_email: true,
      })
    );
  });

  it("shows a red missing-field alert and does not submit for empty title", () => {
    const onSubmit = vi.fn();
    render(<TaskForm onSubmit={onSubmit} onCancel={vi.fn()} />);

    const submitBtn = screen.getByRole("button", { name: /create task/i });
    fireEvent.click(submitBtn);

    expect(onSubmit).not.toHaveBeenCalled();
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toMatch(/title is missing/i);
    expect(alert.className).toContain("text-danger");
    expect(screen.getByPlaceholderText("What needs to be done?").getAttribute("aria-invalid")).toBe("true");

    // Typing a title clears the alert, and the next submit succeeds.
    fireEvent.change(screen.getByPlaceholderText("What needs to be done?"), {
      target: { value: "Now has a title" },
    });
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    fireEvent.click(submitBtn);
    expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ title: "Now has a title" }));
  });

  it("editing a task pre-selects its existing tags", () => {
    const onSubmit = vi.fn();
    render(
      <TaskForm
        onSubmit={onSubmit}
        onCancel={vi.fn()}
        initial={makeTask({ tags: [{ id: "tag-1", name: "urgent", color: "#ff0000" }] })}
      />
    );

    fireEvent.change(screen.getByPlaceholderText("What needs to be done?"), {
      target: { value: "Edit me" },
    });
    fireEvent.click(screen.getByRole("button", { name: /update task/i }));

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ tag_ids: ["tag-1"] })
    );
  });

  it("submitting an edit passes pre-existing plus newly selected tags", () => {
    useAppStore.mockReturnValue({
      tags: [
        { id: "tag-1", name: "urgent", color: "#ff0000" },
        { id: "tag-2", name: "later", color: "#00ff00" },
      ],
      lists: [],
      activeListId: null,
    });
    const onSubmit = vi.fn();
    render(
      <TaskForm
        onSubmit={onSubmit}
        onCancel={vi.fn()}
        initial={makeTask({ tags: [{ id: "tag-1", name: "urgent", color: "#ff0000" }] })}
      />
    );

    fireEvent.change(screen.getByPlaceholderText("What needs to be done?"), {
      target: { value: "Edit me" },
    });
    fireEvent.click(screen.getByRole("button", { name: "later" }));
    fireEvent.click(screen.getByRole("button", { name: /update task/i }));

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ tag_ids: ["tag-1", "tag-2"] })
    );
  });

  it("blocks submit with an inline warning when end time is before start time", () => {
    const onSubmit = vi.fn();
    const { container } = render(<TaskForm onSubmit={onSubmit} onCancel={vi.fn()} />);

    fireEvent.change(screen.getByPlaceholderText("What needs to be done?"), {
      target: { value: "Task" },
    });
    const timeInputs = container.querySelectorAll('input[type="time"]');
    fireEvent.change(timeInputs[0], { target: { value: "10:00" } });
    fireEvent.change(timeInputs[1], { target: { value: "09:00" } });

    expect(screen.getByText("End time must be after the start time")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /create task/i }));
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("submits when the same-day end time follows the start time", () => {
    const onSubmit = vi.fn();
    const { container } = render(<TaskForm onSubmit={onSubmit} onCancel={vi.fn()} />);

    fireEvent.change(screen.getByPlaceholderText("What needs to be done?"), {
      target: { value: "Task" },
    });
    const timeInputs = container.querySelectorAll('input[type="time"]');
    fireEvent.change(timeInputs[0], { target: { value: "09:00" } });
    fireEvent.change(timeInputs[1], { target: { value: "10:00" } });

    expect(screen.queryByText("End time must be after the start time")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /create task/i }));
    expect(onSubmit).toHaveBeenCalled();
  });

  it("includes defaultStatus and boardSectionId in a create payload", () => {
    const onSubmit = vi.fn();
    render(
      <TaskForm
        onSubmit={onSubmit}
        onCancel={vi.fn()}
        defaultStatus={"backlog" as any}
        boardSectionId="sec-1"
      />
    );

    fireEvent.change(screen.getByPlaceholderText("What needs to be done?"), {
      target: { value: "Board task" },
    });
    fireEvent.click(screen.getByRole("button", { name: /create task/i }));

    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({ status: "backlog", board_section_id: "sec-1" })
    );
  });

  it("sends the default medium priority on a create", () => {
    const onSubmit = vi.fn();
    render(<TaskForm onSubmit={onSubmit} onCancel={vi.fn()} />);

    fireEvent.change(screen.getByPlaceholderText("What needs to be done?"), {
      target: { value: "Priority default" },
    });
    fireEvent.click(screen.getByRole("button", { name: /create task/i }));

    expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ priority: 2 }));
  });

  it("sends a picked high priority on a create instead of dropping it", () => {
    const onSubmit = vi.fn();
    render(<TaskForm onSubmit={onSubmit} onCancel={vi.fn()} />);

    fireEvent.change(screen.getByPlaceholderText("What needs to be done?"), {
      target: { value: "Priority high" },
    });
    fireEvent.click(screen.getByRole("combobox", { name: "Priority" }));
    fireEvent.click(screen.getByRole("option", { name: "High" }));
    fireEvent.click(screen.getByRole("button", { name: /create task/i }));

    expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ priority: 1 }));
  });

  it("blocks submit with an inline warning when the due date precedes the start date", () => {
    const onSubmit = vi.fn();
    render(<TaskForm onSubmit={onSubmit} onCancel={vi.fn()} />);

    fireEvent.change(screen.getByPlaceholderText("What needs to be done?"), {
      target: { value: "Task" },
    });
    // Open the Start Date picker and pick day 10 of the current month.
    fireEvent.click(screen.getAllByText("Not set")[0]);
    fireEvent.click(screen.getByRole("button", { name: "10" }));
    // The start button now shows its date; open the Due Date picker and pick
    // day 5, which precedes the start date.
    fireEvent.click(screen.getByText("Not set"));
    fireEvent.click(screen.getByRole("button", { name: "5" }));

    expect(screen.getByText("Due date cannot be before the start date")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /create task/i }));
    expect(onSubmit).not.toHaveBeenCalled();
  });
});
