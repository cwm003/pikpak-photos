package app.pikpakphotos.ui

import android.app.TimePickerDialog
import android.text.format.DateFormat
import java.time.LocalTime
import java.time.format.DateTimeFormatter
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import uniffi.pikpak_core.Settings

@Composable
fun SettingsScreen(vm: AppViewModel, ui: UiState) {
    val s = ui.settings ?: return
    fun save(f: (Settings) -> Settings) = vm.saveSettings(f(s.copy()))
    var root by remember(s.rootName) { mutableStateOf(s.rootName) }

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text("PikPak backup folder", style = MaterialTheme.typography.titleMedium)
        Text("All backups go inside this folder. It cannot be the PikPak root.", style = MaterialTheme.typography.bodySmall)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedTextField(root, { root = it }, Modifier.weight(1f), singleLine = true)
            Button(enabled = root.isNotBlank() && root != s.rootName, onClick = { save { it.copy(rootName = root) } }) { Text("Save") }
        }
        HorizontalDivider()

        Text("Automatic backup", style = MaterialTheme.typography.titleMedium)
        Toggle("Back up automatically", s.scheduleEnabled) { v -> save { it.copy(scheduleEnabled = v) } }
        val ctx = LocalContext.current
        val time = LocalTime.of(s.scheduleTimeMinutes.toInt() / 60, s.scheduleTimeMinutes.toInt() % 60)
        val pattern = if (DateFormat.is24HourFormat(ctx)) "HH:mm" else "h:mm a"
        ListItem(
            headlineContent = { Text("Every day at") },
            supportingContent = { Text("Runs at this time or soon after, once the conditions below are met.") },
            trailingContent = {
                OutlinedButton(enabled = s.scheduleEnabled, onClick = {
                    TimePickerDialog(ctx, { _, h, m -> save { it.copy(scheduleTimeMinutes = (h * 60 + m).toUShort()) } },
                        time.hour, time.minute, DateFormat.is24HourFormat(ctx)).show()
                }) { Text(time.format(DateTimeFormatter.ofPattern(pattern))) }
            },
        )
        Toggle("Also back up new photos right away", s.backupNewMedia, enabled = s.scheduleEnabled) { v ->
            save { it.copy(backupNewMedia = v) }
        }
        Toggle("Wi-Fi only", s.wifiOnly) { v -> save { it.copy(wifiOnly = v) } }
        Toggle("Only while charging", s.chargingOnly) { v -> save { it.copy(chargingOnly = v) } }
        val battEnabled = !s.chargingOnly
        Text(
            if (battEnabled) "Pause below ${s.minBatteryPercent}% battery (unless charging)"
            else "Battery limit not used: backups only run while charging",
            style = MaterialTheme.typography.labelLarge,
            color = if (battEnabled) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
        )
        var batt by remember(s.minBatteryPercent) { mutableStateOf(s.minBatteryPercent.toFloat()) }
        Slider(batt, { batt = it }, valueRange = 0f..80f, steps = 7, enabled = battEnabled,
            onValueChangeFinished = { save { it.copy(minBatteryPercent = batt.toInt().toUByte()) } })
        Toggle("Back up videos", s.backupVideos) { v -> save { it.copy(backupVideos = v) } }
        Text("Parallel uploads: ${s.uploadConcurrency}", style = MaterialTheme.typography.labelLarge)
        var conc by remember(s.uploadConcurrency) { mutableStateOf(s.uploadConcurrency.toFloat()) }
        Slider(conc, { conc = it }, valueRange = 1f..6f, steps = 4,
            onValueChangeFinished = { save { it.copy(uploadConcurrency = conc.toInt().toUByte()) } })
        HorizontalDivider()

        OutlinedButton(onClick = vm::signOut, modifier = Modifier.fillMaxWidth()) { Text("Sign out of PikPak") }
    }
}

@Composable
private fun Toggle(label: String, value: Boolean, enabled: Boolean = true, onChange: (Boolean) -> Unit) {
    ListItem(headlineContent = { Text(label) }, trailingContent = { Switch(value, onChange, enabled = enabled) })
}
