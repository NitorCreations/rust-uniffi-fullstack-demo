#if os(iOS)
    import BackgroundTasks
    import Foundation
    import OSLog

    /// Sends queued saves while the app is in the background.
    ///
    /// An app refresh task runs briefly and often, and a processing task gives larger photo uploads more time.
    /// Both run one pass of the shared core's background sync, which decides whether to send anything
    /// and whether another attempt should be scheduled.
    @MainActor
    enum BackgroundSync {
        /// The task identifiers, which Info.plist lists in `BGTaskSchedulerPermittedIdentifiers`.
        static let refreshIdentifier = "dev.fieldlog.app.sync.refresh"
        static let processingIdentifier = "dev.fieldlog.app.sync.processing"

        /// How long to wait before a retry when the core gives no delay, in seconds.
        private static let defaultRetryDelay: TimeInterval = 15 * 60

        private static let log = Logger(subsystem: "dev.fieldlog.app", category: "background-sync")

        /// Registers both task handlers.
        /// Call this once, before the app finishes launching.
        static func register(account: FieldlogAccount) {
            for identifier in [self.refreshIdentifier, self.processingIdentifier] {
                BGTaskScheduler.shared
                    .register(forTaskWithIdentifier: identifier, using: .main) { task in
                        MainActor.assumeIsolated {
                            Self.run(task, account: account)
                        }
                    }
            }
        }

        /// Asks the system to run a background pass no earlier than `delay` seconds from now.
        static func schedule(after delay: TimeInterval = 0) {
            let start = delay > 0 ? Date(timeIntervalSinceNow: delay) : nil
            let refresh = BGAppRefreshTaskRequest(identifier: Self.refreshIdentifier)
            refresh.earliestBeginDate = start
            let processing = BGProcessingTaskRequest(identifier: Self.processingIdentifier)
            processing.requiresNetworkConnectivity = true
            processing.earliestBeginDate = start
            // Submitting fails in the simulator and when Background App Refresh is off.
            // The foreground sync still sends the saves then, so the failure is only logged.
            for request in [refresh, processing] {
                do {
                    try BGTaskScheduler.shared.submit(request)
                } catch {
                    let failure = error as NSError
                    Self.log.notice(
                        "Could not schedule \(request.identifier, privacy: .public): \(failure.domain, privacy: .public) \(failure.code)"
                    )
                }
            }
        }

        private static func run(_ task: BGTask, account: FieldlogAccount) {
            let pass = Task { @MainActor in
                let result = await account.backgroundPass()
                if case let .retryLater(delaySecs) = result {
                    Self
                        .schedule(after: delaySecs > 0 ? TimeInterval(delaySecs) : Self
                            .defaultRetryDelay)
                }
                task.setTaskCompleted(success: !Task.isCancelled)
            }
            task.expirationHandler = {
                pass.cancel()
            }
        }
    }
#endif
