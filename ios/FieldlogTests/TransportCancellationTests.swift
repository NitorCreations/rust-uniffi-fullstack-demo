@testable import Fieldlog
import Foundation
import Network
import Testing

@Suite(.timeLimit(.minutes(1)))
struct TransportCancellationTests {
    @Test func cancellingSwiftTaskClosesStalledRustHTTPConnection() async throws {
        let queue = DispatchQueue(label: "dev.fieldlog.transport-cancellation-test")
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: .ipv4(.loopback), port: .any)
        let listener = try NWListener(using: parameters)
        defer { listener.cancel() }

        let ready = AsyncStream<Void>.makeStream()
        let accepted = AsyncStream<NWConnection>.makeStream()
        listener.stateUpdateHandler = { state in
            switch state {
                case .ready: ready.continuation.yield(())
                case .failed, .cancelled: ready.continuation.finish()
                default: break
            }
        }
        listener.newConnectionHandler = { connection in
            if case .terminated = accepted.continuation.yield(connection) {
                connection.cancel()
            }
        }
        defer { accepted.continuation.finish() }
        listener.start(queue: queue)
        try #require(
            await firstEvent(ready.stream) != nil,
            "Loopback listener did not become ready"
        )
        let port = try #require(listener.port)
        let client = try FieldlogClient(baseUrl: "http://127.0.0.1:\(port.rawValue)")

        let outcome = AsyncStream<Bool>.makeStream()
        let request = Task {
            do {
                _ = try await client.listEntries()
                outcome.continuation.yield(false)
            } catch {
                outcome.continuation.yield(error is CancellationError)
            }
            outcome.continuation.finish()
        }
        defer { request.cancel() }

        let connection = try #require(
            await firstEvent(accepted.stream),
            "Rust client did not connect"
        )
        defer { connection.cancel() }
        connection.start(queue: queue)
        let headers = AsyncStream<String>.makeStream()
        receiveHeaders(on: connection, reportingTo: headers.continuation)
        let requestHeaders = try #require(
            await firstEvent(headers.stream),
            "Rust client did not send HTTP headers"
        )
        try #require(requestHeaders.hasPrefix("GET /entries/changes HTTP/1.1\r\n"))

        // The listener never sends a response. Only the peer can close the socket before cleanup.
        let peerClosed = AsyncStream<Bool>.makeStream()
        connection
            .receive(minimumIncompleteLength: 1,
                     maximumLength: 4096)
            { data, _, isComplete, error in
                let eof = isComplete && (data?.isEmpty ?? true) && error == nil
                peerClosed.continuation.yield(eof || error == .posix(.ECONNRESET))
                peerClosed.continuation.finish()
            }

        request.cancel()

        // This deadline is well below the Rust client's 10-second HTTP timeout.
        #expect(
            await firstEvent(peerClosed.stream) == true,
            "Cancellation did not close the Rust transport promptly"
        )
        #expect(
            await firstEvent(outcome.stream) == true,
            "The Swift call did not throw CancellationError"
        )
    }
}

private func receiveHeaders(
    on connection: NWConnection,
    reportingTo headers: AsyncStream<String>.Continuation,
    accumulated: Data = Data()
) {
    connection
        .receive(minimumIncompleteLength: 1, maximumLength: 4096) { data, _, isComplete, error in
            var bytes = accumulated
            if let data {
                bytes.append(data)
            }
            if bytes.range(of: Data("\r\n\r\n".utf8)) != nil {
                headers.yield(String(decoding: bytes, as: UTF8.self))
                headers.finish()
            } else if isComplete || error != nil || bytes.count >= 16384 {
                headers.finish()
            } else {
                receiveHeaders(on: connection, reportingTo: headers, accumulated: bytes)
            }
        }
}

private func firstEvent<Value: Sendable>(_ stream: AsyncStream<Value>) async -> Value? {
    await withTaskGroup(of: Value?.self) { group in
        group.addTask {
            var iterator = stream.makeAsyncIterator()
            return await iterator.next()
        }
        group.addTask {
            try? await Task.sleep(for: .seconds(2))
            return nil
        }
        defer { group.cancelAll() }
        return await group.next() ?? nil
    }
}
