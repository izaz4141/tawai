import 'package:flutter_test/flutter_test.dart';
import 'package:tawai/utils/settings.dart';

void main() {
  test('isRemote follows the current server host', () {
    final original = SettingsManager.serverHost.value;
    addTearDown(() => SettingsManager.serverHost.value = original);

    SettingsManager.serverHost.value = '127.0.0.1';
    expect(SettingsManager.isRemote, isFalse);

    SettingsManager.serverHost.value = 'localhost';
    expect(SettingsManager.isRemote, isFalse);

    SettingsManager.serverHost.value = 'http://127.0.0.1:8181';
    expect(SettingsManager.isRemote, isFalse);

    SettingsManager.serverHost.value = 'music.example.com';
    expect(SettingsManager.isRemote, isTrue);

    SettingsManager.serverHost.value = 'https://music.example.com';
    expect(SettingsManager.isRemote, isTrue);
  });
}
