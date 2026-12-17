#if os(iOS)
    import SwiftUI
    import UIKit
    import UniformTypeIdentifiers

    struct EntryCameraView: UIViewControllerRepresentable {
        let finish: (Result<UIImage?, PhotoFailure>) -> Void

        func makeUIViewController(context: Context) -> UIImagePickerController {
            let picker = UIImagePickerController()
            picker.sourceType = .camera
            picker.mediaTypes = [UTType.image.identifier]
            picker.cameraCaptureMode = .photo
            picker.delegate = context.coordinator
            return picker
        }

        func updateUIViewController(_: UIImagePickerController, context _: Context) {}

        func makeCoordinator() -> Coordinator {
            Coordinator(finish: self.finish)
        }

        final class Coordinator: NSObject, UIImagePickerControllerDelegate,
            UINavigationControllerDelegate
        {
            private let finish: (Result<UIImage?, PhotoFailure>) -> Void

            init(finish: @escaping (Result<UIImage?, PhotoFailure>) -> Void) {
                self.finish = finish
            }

            func imagePickerControllerDidCancel(_: UIImagePickerController) {
                self.finish(.success(nil))
            }

            func imagePickerController(
                _: UIImagePickerController,
                didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]
            ) {
                if let image = info[.originalImage] as? UIImage {
                    self.finish(.success(image))
                } else {
                    self.finish(.failure(.unreadable))
                }
            }
        }
    }
#endif
