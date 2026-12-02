import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:toml/toml.dart';

void main() {
  test('settings schema manifest parses as TOML', () {
    final document = TomlDocument.parse(
      File('assets/docs/settings_schema.toml').readAsStringSync(),
    ).toMap();

    expect(document['version'], 1);

    final settings = document['settings'] as Map<String, dynamic>;
    final server = settings['server'] as Map<String, dynamic>;
    final port = server['port'] as Map<String, dynamic>;
    expect(port['default'], 8181);

    final library = settings['library'] as Map<String, dynamic>;
    final organization = library['organization'] as Map<String, dynamic>;
    final namingPattern =
        organization['naming_pattern'] as Map<String, dynamic>;
    expect(
      (namingPattern['default'] as String).contains('{album_artist'),
      isTrue,
    );

    final accounts = settings['accounts'] as Map<String, dynamic>;
    final saved = accounts['saved'] as Map<String, dynamic>;
    final items = saved['items'] as Map<String, dynamic>;
    final apiKey = items['api_key'] as Map<String, dynamic>;
    expect(apiKey['secret'], isTrue);

    final userSettings = document['user_settings'] as Map<String, dynamic>;
    final token = userSettings['listenbrainz_token'] as Map<String, dynamic>;
    expect(token['secret'], isTrue);

    final lyrics = userSettings['lyrics_prefersync'] as Map<String, dynamic>;
    expect(lyrics['default'], isTrue);
  });
}
