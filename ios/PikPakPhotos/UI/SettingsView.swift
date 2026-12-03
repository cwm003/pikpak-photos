import SwiftUI

struct SettingsView: View {
    @EnvironmentObject var model: AppModel
    @State private var root = ""

    var body: some View {
        if let s = model.settings {
            Form {
                Section {
                    HStack {
                        TextField("Folder name", text: $root).autocorrectionDisabled()
                        Button("Save") { var n = s; n.rootName = root; model.save(n) }
                            .disabled(root.trimmingCharacters(in: .whitespaces).isEmpty || root == s.rootName)
                    }
                } header: { Text("PikPak backup folder") } footer: {
                    Text("All backups go inside this folder. It cannot be the PikPak root.")
                }

                Section {
                    Toggle("Back up automatically", isOn: bind(s, \.scheduleEnabled))
                    DatePicker("Every day at", selection: timeBinding(s), displayedComponents: .hourAndMinute)
                        .disabled(!s.scheduleEnabled)
                    Toggle("Wi-Fi only", isOn: bind(s, \.wifiOnly))
                    Toggle("Only while charging", isOn: bind(s, \.chargingOnly))
                    Stepper(s.chargingOnly ? "Battery limit not used while charging only" : "Pause below \(s.minBatteryPercent)% battery",
                            value: bind(s, \.minBatteryPercent), in: 0...80, step: 10)
                        .disabled(s.chargingOnly)
                    Toggle("Back up videos", isOn: bind(s, \.backupVideos))
                    Stepper("Parallel uploads: \(s.uploadConcurrency)", value: bind(s, \.uploadConcurrency), in: 1...6)
                } header: { Text("Automatic backup") } footer: {
                    Text("Backup starts at this time or later. iOS decides the exact moment, usually while charging. Open the app for an immediate backup.")
                }

                Section {
                    Button("Sign out of PikPak", role: .destructive) { model.signOut() }
                }
            }
            .navigationTitle("Settings")
            .onAppear { root = s.rootName }
        }
    }

    private func timeBinding(_ s: Settings) -> Binding<Date> {
        Binding(
            get: {
                Calendar.current.date(bySettingHour: Int(s.scheduleTimeMinutes) / 60, minute: Int(s.scheduleTimeMinutes) % 60,
                                      second: 0, of: Date()) ?? Date()
            },
            set: { d in
                let c = Calendar.current.dateComponents([.hour, .minute], from: d)
                var n = s
                n.scheduleTimeMinutes = UInt16((c.hour ?? 0) * 60 + (c.minute ?? 0))
                model.save(n)
            }
        )
    }

    private func bind<T>(_ s: Settings, _ kp: WritableKeyPath<Settings, T>) -> Binding<T> {
        Binding(get: { s[keyPath: kp] }, set: { v in var n = s; n[keyPath: kp] = v; model.save(n) })
    }
}
