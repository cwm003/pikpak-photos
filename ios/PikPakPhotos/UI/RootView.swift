import SwiftUI

struct RootView: View {
    @EnvironmentObject var model: AppModel

    var body: some View {
        if !model.configured {
            AccountView()
        } else {
            TabView {
                NavigationStack { TimelineView() }
                    .tabItem { Label("Photos", systemImage: "photo.on.rectangle") }
                NavigationStack { BackupView() }
                    .tabItem { Label("Backup", systemImage: "icloud.and.arrow.up") }
                NavigationStack { SettingsView() }
                    .tabItem { Label("Settings", systemImage: "gearshape") }
            }
            .alert(model.message ?? "", isPresented: Binding(
                get: { model.message != nil }, set: { if !$0 { model.message = nil } })) {
                Button("OK", role: .cancel) {}
            }
        }
    }
}

struct AccountView: View {
    @EnvironmentObject var model: AppModel
    @State private var url = "https://dav.pikpak.ai"
    @State private var user = ""
    @State private var pass = ""
    @State private var busy = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("WebDAV server", text: $url)
                        .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                    TextField("Username", text: $user)
                        .keyboardType(.emailAddress).textInputAutocapitalization(.never).autocorrectionDisabled()
                    SecureField("Password", text: $pass)
                } footer: {
                    Text("Use your PikPak WebDAV login. The password is kept in the iOS Keychain.")
                }
                if let error { Text(error).foregroundStyle(.red) }
                Button {
                    busy = true
                    Task {
                        error = await model.signIn(url: url, user: user, pass: pass)
                        busy = false
                    }
                } label: {
                    HStack { if busy { ProgressView() }; Text("Connect") }
                }
                .disabled(busy || user.isEmpty || pass.isEmpty)
            }
            .navigationTitle("Connect PikPak")
        }
    }
}
