import SwiftUI
import AVFoundation
import UIKit

/// Parses `danmowork://pair?hub=<url>&code=<code>` pairing links (QR or deep link).
enum PairLink {
    static func parse(_ text: String) -> (hub: String, code: String)? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let comps = URLComponents(string: trimmed),
              comps.scheme?.lowercased() == "danmowork",
              comps.host?.lowercased() == "pair" else { return nil }
        var hub: String?
        var code: String?
        for item in comps.queryItems ?? [] {
            if item.name == "hub" { hub = item.value }
            if item.name == "code" { code = item.value }
        }
        guard let hub, !hub.isEmpty, let code, !code.isEmpty else { return nil }
        return (hub, code)
    }
}

struct PairView: View {
    @EnvironmentObject private var model: AppModel
    @State private var code = ""
    @State private var showScanner = false

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Text("在电脑上打开 Danmo Work，进入设置里的 Danmo Hub，生成配对码。手机通过 Hub 连接那台电脑，任务仍在电脑上执行。")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                Section {
                    Button {
                        showScanner = true
                    } label: {
                        Label("扫码配对", systemImage: "qrcode.viewfinder")
                    }
                    Button {
                        pasteLink()
                    } label: {
                        Label("粘贴配对链接", systemImage: "doc.on.clipboard")
                    }
                }
                Section("Hub") {
                    TextField("https://hub.danmo.work", text: $model.hubURLText)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                }
                Section("配对码") {
                    TextField("电脑上显示的配对码", text: $code)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .textContentType(.oneTimeCode)
                }
                if !model.error.isEmpty {
                    Section {
                        Text(model.error).foregroundStyle(.red)
                    }
                }
                Section {
                    Button {
                        Task { await model.pair(code: code) }
                    } label: {
                        if model.loading {
                            ProgressView()
                        } else {
                            Text("连接")
                        }
                    }
                    .disabled(code.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || model.loading)
                }
            }
            .navigationTitle("Danmo")
            .frame(maxWidth: 640)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .sheet(isPresented: $showScanner) {
                NavigationStack {
                    QRScannerView { value in
                        handleScanned(value)
                    }
                    .ignoresSafeArea()
                    .navigationTitle("扫码配对")
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("取消") { showScanner = false }
                        }
                    }
                }
            }
        }
    }

    private func pasteLink() {
        guard let text = UIPasteboard.general.string else { return }
        handleScanned(text)
    }

    private func handleScanned(_ value: String) {
        showScanner = false
        guard let link = PairLink.parse(value) else {
            model.error = "无法识别的配对链接"
            return
        }
        model.hubURLText = link.hub
        code = link.code
        Task { await model.pair(code: link.code) }
    }
}

/// Camera QR scanner used for pairing; fires once per presented sheet.
struct QRScannerView: UIViewControllerRepresentable {
    let onScan: (String) -> Void

    func makeUIViewController(context: Context) -> ScannerViewController {
        let controller = ScannerViewController()
        controller.onScan = onScan
        return controller
    }

    func updateUIViewController(_ controller: ScannerViewController, context: Context) {}

    final class ScannerViewController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
        var onScan: ((String) -> Void)?
        private let session = AVCaptureSession()
        private var preview: AVCaptureVideoPreviewLayer?
        private var fired = false

        override func viewDidLoad() {
            super.viewDidLoad()
            view.backgroundColor = .black
            switch AVCaptureDevice.authorizationStatus(for: .video) {
            case .authorized:
                start()
            case .notDetermined:
                AVCaptureDevice.requestAccess(for: .video) { [weak self] granted in
                    DispatchQueue.main.async {
                        if granted { self?.start() }
                    }
                }
            default:
                break
            }
        }

        private func start() {
            guard let device = AVCaptureDevice.default(for: .video),
                  let input = try? AVCaptureDeviceInput(device: device),
                  session.canAddInput(input) else { return }
            session.addInput(input)
            let output = AVCaptureMetadataOutput()
            guard session.canAddOutput(output) else { return }
            session.addOutput(output)
            output.setMetadataObjectsDelegate(self, queue: .main)
            output.metadataObjectTypes = [.qr]
            let preview = AVCaptureVideoPreviewLayer(session: session)
            preview.frame = view.bounds
            preview.videoGravity = .resizeAspectFill
            view.layer.addSublayer(preview)
            self.preview = preview
            let session = self.session
            DispatchQueue.global(qos: .userInitiated).async {
                session.startRunning()
            }
        }

        override func viewDidLayoutSubviews() {
            super.viewDidLayoutSubviews()
            preview?.frame = view.bounds
        }

        override func viewWillDisappear(_ animated: Bool) {
            super.viewWillDisappear(animated)
            if session.isRunning {
                session.stopRunning()
            }
        }

        func metadataOutput(
            _ output: AVCaptureMetadataOutput,
            didOutput metadataObjects: [AVMetadataObject],
            from connection: AVCaptureConnection
        ) {
            guard !fired,
                  let object = metadataObjects.first as? AVMetadataMachineReadableCodeObject,
                  let value = object.stringValue else { return }
            fired = true
            onScan?(value)
        }
    }
}