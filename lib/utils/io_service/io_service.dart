import 'io_service_base.dart';
import 'io_service_stub.dart'
    if (dart.library.io) 'io_service_native.dart'
    if (dart.library.js_interop) 'io_service_wasm.dart';

export 'io_service_base.dart';

class IOServiceFactory {
  static IOService create() => getIOService();
}
