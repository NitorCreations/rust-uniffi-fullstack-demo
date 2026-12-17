// UniFFI may resume the poll continuation synchronously from cancel().
// Serialize that FFI call with the end of polling so it cannot race with free().
private final class UniffiRustFutureCancellation: @unchecked Sendable {
    private let lock = NSLock()
    private var callback: (@Sendable () -> Void)?

    init(_ callback: @escaping @Sendable () -> Void) {
        self.callback = callback
    }

    func cancel() {
        lock.withLock { callback?() }
    }

    func finishPolling() {
        lock.withLock { callback = nil }
    }
}

fileprivate func uniffiRustCallAsync<F, T>(
    rustFutureFunc: () -> UInt64,
    pollFunc: (UInt64, @escaping UniffiRustFutureContinuationCallback, UInt64) -> (),
    completeFunc: (UInt64, UnsafeMutablePointer<RustCallStatus>) -> F,
    freeFunc: (UInt64) -> (),
    cancelFunc: (@Sendable (UInt64) -> Void)? = nil,
    liftFunc: (F) throws -> T,
    errorHandler: ((RustBuffer) throws -> Swift.Error)?
) async throws -> T {
    // UniFFI invokes this helper with try! for nonthrowing exports.
    if cancelFunc != nil {
        try Task.checkCancellation()
    }
    // Future creation has no RustCallStatus, so it does not use makeRustCall().
    uniffiEnsureFieldlogCoreInitialized()
    let rustFuture = rustFutureFunc()
    defer {
        freeFunc(rustFuture)
    }

    func pollUntilReady() async {
        var pollResult: Int8
        repeat {
            pollResult = await withUnsafeContinuation {
                pollFunc(
                    rustFuture,
                    { handle, pollResult in
                        uniffiFutureContinuationCallback(handle: handle, pollResult: pollResult)
                    },
                    uniffiContinuationHandleMap.insert(obj: $0)
                )
            }
        } while pollResult != UNIFFI_RUST_FUTURE_POLL_READY
    }

    if let cancelFunc {
        let cancellation = UniffiRustFutureCancellation { cancelFunc(rustFuture) }
        await withTaskCancellationHandler {
            await pollUntilReady()
        } onCancel: {
            cancellation.cancel()
        }
        cancellation.finishPolling()
    } else {
        await pollUntilReady()
    }

    // Always consume the result, including when a result raced with cancellation.
    // With no result, UniFFI completes with CALL_CANCELLED and drops the Rust future.
    return try liftFunc(makeRustCall(
        { completeFunc(rustFuture, $0) },
        errorHandler: errorHandler
    ))
}
