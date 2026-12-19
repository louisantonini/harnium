use crate::core::Operation;

pub const INVENTORY: &[Operation] = &[
    // Thread lifecycle and recovery
    Operation::discovered(
        "session.thread.start",
        "Start a new thread/session (supports ephemeral non-persisted mode; some params experimental)",
        "app-server client->server thread/start · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadStart · exec/src/cli.rs#Cli::ephemeral · tui/src/slash_command.rs#SlashCommand::New",
    ),
    Operation::discovered(
        "session.thread.resume",
        "Resume a saved thread/session by id, name, --last, or path (history/path/initialTurnsPage params experimental; picker mode in interactive CLI)",
        "app-server client->server thread/resume · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadResume · cli/src/main.rs#ResumeCommand · exec/src/cli.rs#Command::Resume · tui/src/slash_command.rs#SlashCommand::Resume",
    ),
    Operation::discovered(
        "session.thread.fork",
        "Fork a saved thread/session into a new thread (beforeTurnId/path/attachToSource/deferGoalContinuation params experimental; paginated fork requires paginated_threads)",
        "app-server client->server thread/fork · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadFork · cli/src/main.rs#ForkCommand · exec/src/cli.rs#Command::Fork · tui/src/slash_command.rs#SlashCommand::Fork",
    ),
    Operation::discovered(
        "session.thread.unsubscribe",
        "Unsubscribe the current connection from a loaded thread and stop its MCP event streams",
        "app-server client->server thread/unsubscribe · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadUnsubscribe",
    ),
    Operation::discovered(
        "session.thread.archive",
        "Archive a saved thread/session",
        "app-server client->server thread/archive · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadArchive · cli/src/main.rs#Subcommand::Archive · tui/src/slash_command.rs#SlashCommand::Archive",
    ),
    Operation::discovered(
        "session.thread.unarchive",
        "Restore an archived thread/session",
        "app-server client->server thread/unarchive · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadUnarchive · cli/src/main.rs#Subcommand::Unarchive",
    ),
    Operation::discovered(
        "session.thread.delete",
        "Permanently delete a saved thread/session (savedSideChatIds param experimental)",
        "app-server client->server thread/delete · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadDelete · cli/src/main.rs#DeleteCommand · tui/src/slash_command.rs#SlashCommand::Delete",
    ),
    Operation::discovered(
        "session.thread.revert",
        "Revert a thread's history to exclude a specified turn and all subsequent turns",
        "app-server client->server thread/revert · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRevert",
    ),
    Operation::discovered(
        "session.thread.compact.start",
        "Start context compaction for a thread",
        "app-server client->server thread/compact/start · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadCompactStart · tui/src/slash_command.rs#SlashCommand::Compact",
    ),
    Operation::discovered(
        "session.thread.sample",
        "Generate one model response on an ephemeral fork inheriting source thread context [experimental]",
        "app-server client->server thread/sample · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSample",
    ),
    Operation::discovered(
        "session.thread.sample.cancel",
        "Cancel an in-flight thread/sample request on the current connection [experimental]",
        "app-server client->server thread/sample/cancel · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSampleCancel",
    ),
    // Thread discovery, retrieval, pagination, and search
    Operation::discovered(
        "session.thread.list",
        "List persisted threads with filtering, sorting, and cursor pagination (project/parent/ancestor/attached/readStates filters experimental)",
        "app-server client->server thread/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadList",
    ),
    Operation::discovered(
        "session.thread.loaded.list",
        "List currently loaded in-memory thread IDs on the server",
        "app-server client->server thread/loaded/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadLoadedList",
    ),
    Operation::discovered(
        "session.thread.read",
        "Read a thread's metadata and optionally its turns (readState field experimental)",
        "app-server client->server thread/read · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRead",
    ),
    Operation::discovered(
        "session.thread.read_state.update",
        "Update a thread's read/unread state with an optimistic revision check [experimental; requires durable thread read state]",
        "app-server client->server thread/readState/update · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadReadStateUpdate",
    ),
    Operation::discovered(
        "session.thread.turns.list",
        "List paginated turns for a thread (deferImages/metadata fields experimental; requires paginated thread store support)",
        "app-server client->server thread/turns/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadTurnsList",
    ),
    Operation::discovered(
        "session.thread.metadata.list",
        "List paginated turn and thread metadata records for a thread [experimental]",
        "app-server client->server thread/metadata/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadMetadataList",
    ),
    Operation::discovered(
        "session.thread.items.list",
        "List paginated items for a thread or turn (deferImages/deferOutput fields experimental; requires paginated thread store support)",
        "app-server client->server thread/items/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadItemsList",
    ),
    Operation::discovered(
        "session.thread.items.read",
        "Read full deferred item payloads by item ID from persisted thread history [experimental; requires paginated thread store support]",
        "app-server client->server thread/items/read · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadItemsRead",
    ),
    Operation::discovered(
        "session.thread.images.read",
        "Read deferred image payloads referenced in thread history [experimental]",
        "app-server client->server thread/images/read · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadImageRead",
    ),
    Operation::discovered(
        "session.thread.timeline.list",
        "List canonical rollout timeline entries (items and turn boundaries) for a thread [experimental]",
        "app-server client->server thread/timeline/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadTimelineList",
    ),
    Operation::discovered(
        "session.thread.search",
        "Search persisted threads and return final ranked results [experimental]",
        "app-server client->server thread/search · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSearch",
    ),
    Operation::discovered(
        "session.thread.search.stream",
        "Search persisted threads with incremental thread/search/partial notifications [experimental]",
        "app-server client->server thread/search/stream · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSearchStream",
    ),
    Operation::discovered(
        "session.thread.search.cancel",
        "Cancel an in-flight thread/search request on the current connection [experimental]",
        "app-server client->server thread/search/cancel · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSearchCancel",
    ),
    Operation::discovered(
        "session.thread.search.stream.cancel",
        "Cancel an in-flight thread/search/stream request on the current connection [experimental]",
        "app-server client->server thread/search/stream/cancel · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSearchStreamCancel",
    ),
    Operation::discovered(
        "session.thread.search.occurrences",
        "Search matching occurrences within a single thread's persisted paginated history [experimental]",
        "app-server client->server thread/searchOccurrences · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSearchOccurrences",
    ),
    Operation::discovered(
        "session.conversation.summary",
        "Read a persisted conversation summary by conversation ID or rollout path [deprecated v1]",
        "app-server client->server getConversationSummary · app-server-protocol/src/protocol/common.rs#ClientRequest::GetConversationSummary",
    ),
    // Thread metadata, settings, goals, queues, attachments, and sections
    Operation::discovered(
        "session.thread.name.set",
        "Set or update a thread's display name",
        "app-server client->server thread/name/set · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSetName · tui/src/slash_command.rs#SlashCommand::Rename",
    ),
    Operation::discovered(
        "session.thread.metadata.update",
        "Update persisted thread metadata (projectId and daybreakEnabled fields experimental)",
        "app-server client->server thread/metadata/update · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadMetadataUpdate",
    ),
    Operation::discovered(
        "session.thread.settings.update",
        "Update runtime settings on a thread [experimental]",
        "app-server client->server thread/settings/update · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSettingsUpdate",
    ),
    Operation::discovered(
        "session.thread.goal.set",
        "Set or update a thread's long-running task goal (feature-gated in TUI)",
        "app-server client->server thread/goal/set · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadGoalSet · tui/src/slash_command.rs#SlashCommand::Goal",
    ),
    Operation::discovered(
        "session.thread.goal.get",
        "Read a thread's current long-running task goal (feature-gated in TUI)",
        "app-server client->server thread/goal/get · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadGoalGet · tui/src/slash_command.rs#SlashCommand::Goal",
    ),
    Operation::discovered(
        "session.thread.goal.clear",
        "Clear a thread's long-running task goal",
        "app-server client->server thread/goal/clear · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadGoalClear",
    ),
    Operation::discovered(
        "session.thread.queue.add",
        "Queue a message for an existing thread [experimental]",
        "app-server client->server thread/queue/add · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadQueueAdd · cli/src/queue_cmd.rs#QueueCommand",
    ),
    Operation::discovered(
        "session.thread.queue.list",
        "List queued messages for a thread [experimental]",
        "app-server client->server thread/queue/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadQueueList",
    ),
    Operation::discovered(
        "session.thread.queue.update",
        "Update a queued message on a thread [experimental]",
        "app-server client->server thread/queue/update · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadQueueUpdate",
    ),
    Operation::discovered(
        "session.thread.queue.delete",
        "Delete a queued message from a thread [experimental]",
        "app-server client->server thread/queue/delete · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadQueueDelete",
    ),
    Operation::discovered(
        "session.thread.queue.reorder",
        "Reorder queued messages on a thread [experimental]",
        "app-server client->server thread/queue/reorder · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadQueueReorder",
    ),
    Operation::discovered(
        "session.thread.queue.start",
        "Start executing queued messages on a thread [experimental]",
        "app-server client->server thread/queue/start · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadQueueStart",
    ),
    Operation::discovered(
        "session.thread.attachment.add",
        "Associate a typed attachment with a thread [requires thread store attachment support]",
        "app-server client->server thread/attachment/add · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadAttachmentAdd",
    ),
    Operation::discovered(
        "session.thread.attachment.list",
        "List attachments associated with a thread [requires thread store attachment support]",
        "app-server client->server thread/attachment/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadAttachmentList",
    ),
    Operation::discovered(
        "session.thread.attachment.owner.list",
        "List threads owning a given attachment type and identity key [requires thread store attachment support]",
        "app-server client->server thread/attachmentOwner/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadAttachmentOwnerList",
    ),
    Operation::discovered(
        "session.thread.attachment.remove",
        "Remove an attachment association from a thread [requires thread store attachment support]",
        "app-server client->server thread/attachment/remove · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadAttachmentRemove",
    ),
    Operation::discovered(
        "session.thread.section.move",
        "Move a thread into, within, or out of a thread section [requires sqlite state]",
        "app-server client->server thread/section/move · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSectionMove",
    ),
    Operation::discovered(
        "session.section.list",
        "List persisted thread sections [requires sqlite state]",
        "app-server client->server threadSection/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSectionList",
    ),
    Operation::discovered(
        "session.section.create",
        "Create a persisted thread section [requires sqlite state]",
        "app-server client->server threadSection/create · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSectionCreate",
    ),
    Operation::discovered(
        "session.section.update",
        "Update a persisted thread section [requires sqlite state]",
        "app-server client->server threadSection/update · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSectionUpdate",
    ),
    Operation::discovered(
        "session.section.delete",
        "Delete a persisted thread section [requires sqlite state]",
        "app-server client->server threadSection/delete · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadSectionDelete",
    ),
    // Thread runtime controls, history injection, guardian review, terminals, and environment
    Operation::discovered(
        "session.thread.inject_items",
        "Append raw Responses API items to a thread's history without starting a user turn",
        "app-server client->server thread/inject_items · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadInjectItems",
    ),
    Operation::discovered(
        "session.thread.prepare_approved_plan",
        "Prepare and store an approved plan markdown and optional attachment on a thread [experimental]",
        "app-server client->server thread/prepareApprovedPlan · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadPrepareApprovedPlan",
    ),
    Operation::discovered(
        "session.thread.shell_command",
        "Run a user shell command in a thread's context",
        "app-server client->server thread/shellCommand · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadShellCommand",
    ),
    Operation::discovered(
        "session.thread.guardian_review",
        "Assess a supplied tool call against an idle thread's history without executing it [experimental]",
        "app-server client->server thread/guardianReview · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadGuardianReview",
    ),
    Operation::discovered(
        "session.thread.approve_guardian_denied_action",
        "Approve one retry of a recent guardian-denied action on a thread",
        "app-server client->server thread/approveGuardianDeniedAction · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadApproveGuardianDeniedAction · tui/src/slash_command.rs#SlashCommand::AutoReview",
    ),
    Operation::discovered(
        "session.thread.elicitation.increment",
        "Increment a thread's out-of-band elicitation counter to pause timeout accounting [experimental]",
        "app-server client->server thread/increment_elicitation · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadIncrementElicitation",
    ),
    Operation::discovered(
        "session.thread.elicitation.decrement",
        "Decrement a thread's out-of-band elicitation counter to resume timeout accounting at zero [experimental]",
        "app-server client->server thread/decrement_elicitation · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadDecrementElicitation",
    ),
    Operation::discovered(
        "session.thread.prediction.request",
        "Request a thread prediction [experimental; unimplemented, returns method_not_found]",
        "app-server client->server thread/prediction/request · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadPredictionRequest · app-server/src/message_processor.rs#MessageProcessor::process_request",
    ),
    Operation::discovered(
        "session.thread.environment.attach",
        "Attach a prepared execution environment to a thread with an active turn [experimental; stdio host only]",
        "app-server client->server thread/environment/attach · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadEnvironmentAttach · app-server/src/message_processor.rs#MessageProcessor::process_request",
    ),
    Operation::discovered(
        "session.thread.background_terminals.list",
        "List background terminals belonging to a thread [experimental]",
        "app-server client->server thread/backgroundTerminals/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadBackgroundTerminalsList · tui/src/slash_command.rs#SlashCommand::Ps",
    ),
    Operation::discovered(
        "session.thread.background_terminals.clean",
        "Stop and clean all background terminals belonging to a thread [experimental]",
        "app-server client->server thread/backgroundTerminals/clean · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadBackgroundTerminalsClean · tui/src/slash_command.rs#SlashCommand::Stop",
    ),
    Operation::discovered(
        "session.thread.background_terminals.terminate",
        "Terminate a specific background terminal belonging to a thread [experimental]",
        "app-server client->server thread/backgroundTerminals/terminate · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadBackgroundTerminalsTerminate",
    ),
    // Thread realtime voice/audio sessions
    Operation::discovered(
        "session.thread.realtime.start",
        "Start a realtime voice/audio session on a thread [experimental]",
        "app-server client->server thread/realtime/start · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRealtimeStart · tui/src/slash_command.rs#SlashCommand::Voice",
    ),
    Operation::discovered(
        "session.thread.realtime.append_audio",
        "Append input audio chunks to a thread's active realtime session [experimental]",
        "app-server client->server thread/realtime/appendAudio · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRealtimeAppendAudio",
    ),
    Operation::discovered(
        "session.thread.realtime.append_text",
        "Append text input to a thread's active realtime session [experimental]",
        "app-server client->server thread/realtime/appendText · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRealtimeAppendText",
    ),
    Operation::discovered(
        "session.thread.realtime.append_speech",
        "Append speech input to a thread's active realtime session [experimental]",
        "app-server client->server thread/realtime/appendSpeech · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRealtimeAppendSpeech",
    ),
    Operation::discovered(
        "session.thread.realtime.stop",
        "Stop a thread's active realtime session [experimental]",
        "app-server client->server thread/realtime/stop · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRealtimeStop · tui/src/slash_command.rs#SlashCommand::Voice",
    ),
    Operation::discovered(
        "session.thread.realtime.list",
        "List persisted realtime session history for a thread [experimental]",
        "app-server client->server thread/realtime/list · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRealtimeList",
    ),
    Operation::discovered(
        "session.thread.realtime.list_voices",
        "List available voices for thread realtime sessions [experimental]",
        "app-server client->server thread/realtime/listVoices · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadRealtimeListVoices · tui/src/slash_command.rs#SlashCommand::Voice",
    ),
    // Persisted memory, rollout, and database storage maintenance
    Operation::discovered(
        "session.thread.memory.mode.set",
        "Set per-thread memory usage and generation mode [experimental]",
        "app-server client->server thread/memoryMode/set · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadMemoryModeSet · tui/src/slash_command.rs#SlashCommand::Memories",
    ),
    Operation::discovered(
        "session.thread.memory.read",
        "Read the selected memory summary for a loaded thread [experimental]",
        "app-server client->server thread/memory/read · app-server-protocol/src/protocol/common.rs#ClientRequest::ThreadMemoryRead",
    ),
    Operation::discovered(
        "session.memory.status",
        "Inspect global consolidated session memory status [experimental]",
        "app-server client->server memory/status · app-server-protocol/src/protocol/common.rs#ClientRequest::MemoryStatus",
    ),
    Operation::discovered(
        "session.memory.reset",
        "Reset local persisted session memory state [experimental; CLI debug command hidden]",
        "app-server client->server memory/reset · app-server-protocol/src/protocol/common.rs#ClientRequest::MemoryReset · cli/src/main.rs#DebugSubcommand::ClearMemories",
    ),
    Operation::discovered(
        "session.rollout.compress",
        "Start a best-effort background compression pass for cold local rollouts [experimental]",
        "app-server client->server rollout/compress · app-server-protocol/src/protocol/common.rs#ClientRequest::RolloutCompress",
    ),
    Operation::discovered(
        "session.rollout.migrate.inspect",
        "Inspect legacy local rollout sessions eligible for migration to paginated thread history without modifying them",
        "cli/src/migrate_rollouts.rs#MigrateRolloutsCommand",
    ),
    Operation::discovered(
        "session.rollout.migrate.apply",
        "Migrate legacy local rollout sessions to paginated thread history (--apply)",
        "cli/src/migrate_rollouts.rs#MigrateRolloutsCommand",
    ),
    Operation::discovered(
        "session.storage.migrate_nfs_db",
        "Migrate configured SQLite session/state databases to DELETE journal mode in place [experimental]",
        "cli/src/migrate_nfs_db.rs#MigrateNfsDbCommand",
    ),
    Operation::discovered(
        "session.rollout.trace_reduce",
        "Replay a rollout trace bundle and write reduced session state JSON [hidden debug command]",
        "cli/src/main.rs#DebugTraceReduceCommand",
    ),
    // Thread events (server->client notifications)
    Operation::discovered(
        "session.event.thread.started",
        "Observe notification that a thread was started",
        "app-server server->client thread/started · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadStarted",
    ),
    Operation::discovered(
        "session.event.thread.status.changed",
        "Observe notification that a thread's runtime status changed",
        "app-server server->client thread/status/changed · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadStatusChanged",
    ),
    Operation::discovered(
        "session.event.thread.read_state.changed",
        "Observe notification that a thread's read/unread state changed [experimental]",
        "app-server server->client thread/readState/changed · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadReadStateChanged",
    ),
    Operation::discovered(
        "session.event.thread.archived",
        "Observe notification that a thread was archived",
        "app-server server->client thread/archived · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadArchived",
    ),
    Operation::discovered(
        "session.event.thread.deleted",
        "Observe notification that a thread was permanently deleted",
        "app-server server->client thread/deleted · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadDeleted",
    ),
    Operation::discovered(
        "session.event.thread.unarchived",
        "Observe notification that a thread was unarchived",
        "app-server server->client thread/unarchived · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadUnarchived",
    ),
    Operation::discovered(
        "session.event.thread.closed",
        "Observe notification that a loaded thread was closed/unloaded",
        "app-server server->client thread/closed · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadClosed",
    ),
    Operation::discovered(
        "session.event.thread.reverted",
        "Observe notification that a thread's history was reverted",
        "app-server server->client thread/reverted · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadReverted",
    ),
    Operation::discovered(
        "session.event.thread.name.updated",
        "Observe notification that a thread's display name was updated",
        "app-server server->client thread/name/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadNameUpdated",
    ),
    Operation::discovered(
        "session.event.thread.section.changed",
        "Observe notification that thread section definitions or membership changed",
        "app-server server->client thread/section/changed · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadSectionChanged",
    ),
    Operation::discovered(
        "session.event.thread.attachment.updated",
        "Observe notification that a thread's attachments changed",
        "app-server server->client thread/attachment/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadAttachmentUpdated",
    ),
    Operation::discovered(
        "session.event.thread.goal.updated",
        "Observe notification that a thread's goal was set or updated",
        "app-server server->client thread/goal/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadGoalUpdated",
    ),
    Operation::discovered(
        "session.event.thread.goal.cleared",
        "Observe notification that a thread's goal was cleared",
        "app-server server->client thread/goal/cleared · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadGoalCleared",
    ),
    Operation::discovered(
        "session.event.thread.prediction.updated",
        "Observe notification that a thread's next-action prediction updated [experimental]",
        "app-server server->client thread/prediction/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadPredictionUpdated",
    ),
    Operation::discovered(
        "session.event.thread.queue.changed",
        "Observe notification that a thread's message queue changed [experimental]",
        "app-server server->client thread/queue/changed · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadQueueChanged",
    ),
    Operation::discovered(
        "session.event.thread.project.updated",
        "Observe notification that a thread's project association changed [experimental]",
        "app-server server->client thread/project/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadProjectUpdated",
    ),
    Operation::discovered(
        "session.event.thread.environment.connected",
        "Observe notification that a thread connected to an execution environment [experimental]",
        "app-server server->client thread/environment/connected · app-server-protocol/src/protocol/common.rs#ServerNotification::EnvironmentConnected",
    ),
    Operation::discovered(
        "session.event.thread.environment.disconnected",
        "Observe notification that a thread disconnected from an execution environment [experimental]",
        "app-server server->client thread/environment/disconnected · app-server-protocol/src/protocol/common.rs#ServerNotification::EnvironmentDisconnected",
    ),
    Operation::discovered(
        "session.event.thread.settings.updated",
        "Observe notification that a thread's runtime settings changed [experimental]",
        "app-server server->client thread/settings/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadSettingsUpdated",
    ),
    Operation::discovered(
        "session.event.thread.token_usage.updated",
        "Observe notification that a thread's token usage updated",
        "app-server server->client thread/tokenUsage/updated · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadTokenUsageUpdated",
    ),
    Operation::discovered(
        "session.event.thread.sample.text_delta",
        "Observe provisional streamed assistant text delta for a thread/sample request [experimental]",
        "app-server server->client thread/sample/textDelta · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadSampleTextDelta",
    ),
    Operation::discovered(
        "session.event.thread.search.partial",
        "Observe incremental partial search results for a thread/search/stream request [experimental]",
        "app-server server->client thread/search/partial · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadSearchPartial",
    ),
    Operation::discovered(
        "session.event.thread.compacted",
        "Observe notification that a thread's context was compacted [deprecated: use ContextCompaction item]",
        "app-server server->client thread/compacted · app-server-protocol/src/protocol/common.rs#ServerNotification::ContextCompacted",
    ),
    Operation::discovered(
        "session.event.thread.realtime.started",
        "Observe notification that a thread's realtime session started [experimental]",
        "app-server server->client thread/realtime/started · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadRealtimeStarted",
    ),
    Operation::discovered(
        "session.event.thread.realtime.item_added",
        "Observe notification that an item was added to a thread's realtime session [experimental]",
        "app-server server->client thread/realtime/itemAdded · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadRealtimeItemAdded",
    ),
    Operation::discovered(
        "session.event.thread.realtime.item.started",
        "Observe notification that a realtime item started on a thread [experimental]",
        "app-server server->client thread/realtime/item/started · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadRealtimeItemStarted",
    ),
    Operation::discovered(
        "session.event.thread.realtime.item.transcript_delta",
        "Observe streamed transcript delta for a realtime item on a thread [experimental]",
        "app-server server->client thread/realtime/item/transcript/delta · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadRealtimeItemTranscriptDelta",
    ),
    Operation::discovered(
        "session.event.thread.realtime.item.completed",
        "Observe notification that a realtime item completed on a thread [experimental]",
        "app-server server->client thread/realtime/item/completed · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadRealtimeItemCompleted",
    ),
    Operation::discovered(
        "session.event.thread.realtime.transcript_delta",
        "Observe streamed transcript delta for a thread's realtime session [experimental]",
        "app-server server->client thread/realtime/transcript/delta · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadRealtimeTranscriptDelta",
    ),
    Operation::discovered(
        "session.event.thread.realtime.transcript_done",
        "Observe completed transcript for a thread's realtime session [experimental]",
        "app-server server->client thread/realtime/transcript/done · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadRealtimeTranscriptDone",
    ),
    Operation::discovered(
        "session.event.thread.realtime.output_audio_delta",
        "Observe streamed output audio delta for a thread's realtime session [experimental]",
        "app-server server->client thread/realtime/outputAudio/delta · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadRealtimeOutputAudioDelta",
    ),
    Operation::discovered(
        "session.event.thread.realtime.sdp",
        "Observe WebRTC SDP payload for a thread's realtime session [experimental]",
        "app-server server->client thread/realtime/sdp · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadRealtimeSdp",
    ),
    Operation::discovered(
        "session.event.thread.realtime.error",
        "Observe error notification for a thread's realtime session [experimental]",
        "app-server server->client thread/realtime/error · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadRealtimeError",
    ),
    Operation::discovered(
        "session.event.thread.realtime.closed",
        "Observe notification that a thread's realtime session closed [experimental]",
        "app-server server->client thread/realtime/closed · app-server-protocol/src/protocol/common.rs#ServerNotification::ThreadRealtimeClosed",
    ),
];
