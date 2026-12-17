import Foundation

/// Stable UI errors.
/// Backend or transport details may contain data that should not be displayed.
enum FieldlogFailure: Error, Equatable, CaseIterable {
    case notConfigured
    case invalidBackend
    case invalidIssuer
    case httpsRequired
    case signInRequired
    case wrongRetryAccount
    case wrongDeletionAccount
    case accountChanged
    case signInCancelled
    case authentication
    case developmentTLS
    case releaseConfiguration
    case releaseBackendFixed
    case releaseIssuerFixed
    case invalidDraft
    case network
    case conflict
    case staleEdit
    case server
    case busy
    case offlineStorage
    case pendingEdit
    case queueFull

    init(_ error: any Error) {
        switch error {
            case let failure as FieldlogFailure: self = failure
            case AuthError.Cancelled: self = .signInCancelled
            case AuthError.NotSignedIn: self = .signInRequired
            case is AuthError: self = .authentication
            case OfflineError.QueueFull: self = .queueFull
            case OfflineError.AlreadyPending: self = .pendingEdit
            case is OfflineError: self = .offlineStorage
            case SyncError.Busy, SyncError.NotEligible: self = .busy
            case SyncError.StaleReview: self = .staleEdit
            case SyncError.InvalidDraft: self = .invalidDraft
            case SyncError.Storage: self = .offlineStorage
            case let error as FieldlogError: self.init(errorKind(error: error))
            default: self = .server
        }
    }

    init(_ kind: ErrorKind) {
        switch kind {
            case .invalid: self = .invalidDraft
            case .staleRevision: self = .staleEdit
            case .requestReused: self = .conflict
            case .unauthorized: self = .signInRequired
            case .authentication: self = .authentication
            case .retryable: self = .network
            case .missing, .failed: self = .server
        }
    }

    init(_ kind: SyncFailureKind) {
        switch kind {
            case .network: self = .network
            case .unauthenticated: self = .signInRequired
            case .rejected: self = .invalidDraft
            case .requestIdMismatch: self = .conflict
            case .entryMissing, .failed, .unexpectedResponse: self = .server
            case .queueStorage, .confirmedCleanup: self = .offlineStorage
        }
    }

    var message: LocalizedStringResource {
        switch self {
            case .notConfigured: "Set a backend URL in Settings."
            case .invalidBackend: "Enter a valid HTTP or HTTPS backend URL without credentials, a query, or a fragment."
            case .invalidIssuer: "Enter a valid HTTPS identity provider issuer URL."
            case .httpsRequired: "Sign-in requires an HTTPS backend URL."
            case .signInRequired: "Sign in again to access this account."
            case .wrongRetryAccount: "You signed in to a different account. The deletion request was not resent."
            case .wrongDeletionAccount: "You signed in to a different account. Nothing was deleted."
            case .accountChanged: "The account changed while this note was open. It was not saved."
            case .signInCancelled: "Sign-in was canceled."
            case .authentication: "Sign-in or secure storage failed. Check your connection and try again."
            case .developmentTLS:
                "The development TLS configuration is incomplete, invalid, or does not match the issuer and backend. Check or remove it and restart the app."
            case .releaseConfiguration: "This release is not configured correctly. Contact support."
            case .releaseBackendFixed: "The backend is fixed for this release."
            case .releaseIssuerFixed: "The identity provider is fixed for this release."
            case .invalidDraft: "The note was not accepted. Check the draft and try again."
            case .network: "Could not reach the server or read its response. Check your connection and try again."
            case .conflict: "The server has already used this save request for a different note."
            case .staleEdit:
                "This note changed on another device. Copy anything you need from your draft, then reopen the note to edit the latest version."
            case .server: "The server could not complete the request. Try again."
            case .busy: "Another change is in progress. Try again in a moment."
            case .offlineStorage: "Could not access offline storage on this device."
            case .pendingEdit: "This note already has a pending edit. Sync or discard it before changing the note again."
            case .queueFull: "The offline queue is full. Sync or discard pending saves to make room."
        }
    }
}
