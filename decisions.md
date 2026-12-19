# Concerto decisions

## To do

### 04. Where should Claude's permission requests appear?

Live mode currently denies operations that Claude Code would pause to ask about. For interactive approvals, I suggest a prompt in the requesting session and a waiting badge in the navigator. Background requests would never interrupt typing or take focus. You could jump to the next pending request with one key.

Should requests stay in their own sessions like this, or would you prefer a single review queue across all sessions?

**Answer:**

## Resolved

### 03. Which changes should the session show before a developer's work is merged?

Two developers can edit the same path in different worktrees. The choice affects both the diff you see and the file `e` opens in Neovim.

I suggest showing the session branch's changes against its base first, then grouping unmerged changes by developer. Each row opens the exact worktree it came from. Selecting a developer narrows the list to their changes.

Would you prefer that combined view, or should unmerged changes only appear when you select a developer?

**Answer:** I think by default NeoVim will open on the session's base branch and then we can add functionality that allows you to open up the diff in a specific worktree. But I don't think we need to deal with merging unmerged changes or anything. We can still just rely on Git

**Decision:** Use Git as the source of truth. Open Neovim on the session's base branch by default. Don't combine unmerged changes across worktrees. Later, allow opening a diff in a specific worktree.

### 02. Which merges need your approval?

I suggest giving each session a private integration branch. The manager can merge a developer's changes into that branch after the configured review and checks pass. You review the combined diff before anything lands on your original branch. Conflicts or failed checks go back to the developer.

Should that be the default, or do you want to approve each developer's merge too?

**Answer:** Yes I think each session gets a branch And all the changes from each member of the team get merged into that branch by the manager agent . It can be branched off of whatever. It could be branched off of master. It could be branched off another branch

**Decision:** Each session gets its own integration branch based on any branch you choose. The manager merges reviewed team changes into the session branch. Merging the combined result back into the base branch is a separate step requiring your approval.

### 01. What should happen when two sessions edit the same checkout?

Git shows changes for the whole checkout. If both sessions edit the same file, a working tree diff alone can't tell us who changed which lines.

I suggest opening the first session in the current checkout and offering a separate Git worktree when starting a second editing session there. If you choose to share the checkout, we'd label its diff as shared. Would you prefer that, or a different default?

**Answer:** I think the best way to go about this is that all agent sessions should work. In fact not even just sessions, but every single agent should be working on its own work tree The model that we're using to build this has worked very well for me so I think we should almost deliberately have this sort of manager agent in every session. Its responsibility is delegating to agents. The agents create their own work trees. There's some sort of review strategy and then those changes get merged in and then the agents start new work trees. This kind of turns it into more of a harness than just a tool but I think that's the right way to go about it. I really like the style of development.

We can make these things that are very configurable, where you don't have to tell the LLM, right, but it'll just know that it's like, "Okay I want three agents. I want to use this review strategy." We can have sets of review strategies or users can add skills that sort of describe custom review strategies. Then the manager agent should just pick these things up and then use them as its orchestration method.

**Decision:** Concerto coordinates a team per session. Each session has a manager that delegates work. Each participant gets an isolated Git worktree, including the manager. Developers work in fresh worktrees for each assignment. Review comes before integration. After a merge, the next assignment starts in a new worktree.

The manager reads the configured team size and review strategy without needing a prompt each session. Support built-in strategies and custom strategies described by user skills.

### First prototype

Build `cto` in Rust with simulated sessions. Highlighting a session previews it in the full center pane and updates the agent and file lists. Enter switches sessions. Esc cancels. Both sidebars can collapse independently.

### Development workflow

Two developers implement and review each other's work. Aim for an even split between building and reviewing, with no idle time waiting for a review. The conductor coordinates handoffs, tracks decisions, and verifies the integrated TUI in tmux.
