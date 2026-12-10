import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_svg/flutter_svg.dart';

import 'package:nadeko_ui/nadeko_ui.dart' show AppTheme;
import 'package:tawai/utils/settings.dart';
import 'package:tawai/utils/api_service.dart';
import 'package:tawai/ui/widgets/dialog/account_manager_dialog.dart';

class LoginPage extends StatefulWidget {
  final VoidCallback onLoginSuccess;

  const LoginPage({super.key, required this.onLoginSuccess});

  @override
  State<LoginPage> createState() => _LoginPageState();
}

class _LoginPageState extends State<LoginPage> {
  final _usernameController = TextEditingController();
  final _passwordController = TextEditingController();
  bool _isLoading = false;
  String? _errorMessage;
  bool _obscurePassword = true;

  @override
  void initState() {
    super.initState();
  }

  @override
  void dispose() {
    _usernameController.dispose();
    _passwordController.dispose();
    super.dispose();
  }

  Future<void> _login() async {
    setState(() {
      _isLoading = true;
      _errorMessage = null;
    });

    final success = await APIService.instance.login(
      username: _usernameController.text,
      password: _passwordController.text,
    );

    if (!mounted) return;

    setState(() {
      _isLoading = false;
    });

    if (success) {
      TextInput.finishAutofillContext();
      SettingsManager.isLoggedIn.value = true;
      widget.onLoginSuccess();
    } else {
      setState(() {
        _errorMessage = 'Invalid username or password';
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final textTheme = Theme.of(context).textTheme;

    return Scaffold(
      body: Stack(
        children: [
          Center(
            child: SingleChildScrollView(
              padding: EdgeInsets.all(
                AppTheme.spaceLG * AppTheme.spaceScale(context),
              ),
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 400),
                child: Card(
                  elevation: 2,
                  child: Padding(
                    padding: EdgeInsets.all(
                      AppTheme.spaceLG * AppTheme.spaceScale(context),
                    ),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        SizedBox(
                          height:
                              AppTheme.iconXXL *
                              2 *
                              AppTheme.iconScale(context),
                          child: SvgPicture.asset(
                            'assets/icons/tawai-filled.svg',
                          ),
                        ),
                        SizedBox(
                          height:
                              AppTheme.spaceMD * AppTheme.spaceScale(context),
                        ),
                        Text(
                          'Tawai',
                          style: textTheme.headlineMedium?.copyWith(
                            color: colors.primary,
                            fontWeight: FontWeight.bold,
                          ),
                        ),
                        SizedBox(
                          height:
                              AppTheme.spaceSM * AppTheme.spaceScale(context),
                        ),
                        Text(
                          'Sign in to continue',
                          style: textTheme.bodyMedium?.copyWith(
                            color: colors.onSurfaceVariant,
                          ),
                        ),
                        SizedBox(
                          height:
                              AppTheme.spaceLG * AppTheme.spaceScale(context),
                        ),
                        AutofillGroup(
                          child: Column(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              TextField(
                                controller: _usernameController,
                                autofocus: true,
                                autofillHints: const [AutofillHints.username],
                                style: textTheme.bodyMedium?.copyWith(
                                  color: colors.onSurfaceVariant,
                                ),
                                decoration: InputDecoration(
                                  labelText: 'Username',
                                  labelStyle: textTheme.bodyMedium?.copyWith(
                                    color: colors.onSurfaceVariant,
                                  ),
                                  prefixIcon: Icon(
                                    Icons.person_outline,
                                    color: colors.onSurfaceVariant,
                                    size:
                                        AppTheme.iconMD *
                                        AppTheme.iconScale(context),
                                  ),
                                  border: OutlineInputBorder(
                                    borderRadius: BorderRadius.circular(
                                      AppTheme.radiusMD,
                                    ),
                                  ),
                                ),
                                textInputAction: TextInputAction.next,
                              ),
                              SizedBox(
                                height:
                                    AppTheme.spaceMD *
                                    AppTheme.spaceScale(context),
                              ),
                              TextField(
                                controller: _passwordController,
                                keyboardType: TextInputType.visiblePassword,
                                obscureText: _obscurePassword,
                                autofillHints: const [AutofillHints.password],
                                style: textTheme.bodyMedium?.copyWith(
                                  color: colors.onSurfaceVariant,
                                ),
                                decoration: InputDecoration(
                                  labelText: 'Password',
                                  labelStyle: textTheme.bodyMedium?.copyWith(
                                    color: colors.onSurfaceVariant,
                                  ),
                                  prefixIcon: Icon(
                                    Icons.lock_outline,
                                    color: colors.onSurfaceVariant,
                                    size:
                                        AppTheme.iconMD *
                                        AppTheme.iconScale(context),
                                  ),
                                  suffixIcon: IconButton(
                                    icon: Icon(
                                      _obscurePassword
                                          ? Icons.visibility_off
                                          : Icons.visibility,
                                      color: colors.onSurfaceVariant,
                                      size:
                                          AppTheme.iconMD *
                                          AppTheme.iconScale(context),
                                    ),
                                    onPressed: () {
                                      setState(() {
                                        _obscurePassword = !_obscurePassword;
                                      });
                                    },
                                  ),
                                  border: OutlineInputBorder(
                                    borderRadius: BorderRadius.circular(
                                      AppTheme.radiusMD,
                                    ),
                                  ),
                                ),
                                textInputAction: TextInputAction.done,
                                onSubmitted: (_) => _login(),
                              ),
                            ],
                          ),
                        ),
                        if (_errorMessage != null) ...[
                          SizedBox(
                            height:
                                AppTheme.spaceMD * AppTheme.spaceScale(context),
                          ),
                          Text(
                            _errorMessage!,
                            style: textTheme.bodyMedium?.copyWith(
                              color: colors.error,
                            ),
                          ),
                        ],
                        SizedBox(
                          height:
                              AppTheme.spaceLG * AppTheme.spaceScale(context),
                        ),
                        SizedBox(
                          width: double.infinity,
                          child: FilledButton(
                            onPressed: _isLoading ? null : _login,
                            style: FilledButton.styleFrom(
                              padding: EdgeInsets.symmetric(
                                vertical:
                                    AppTheme.spaceLG *
                                    AppTheme.spaceScale(context),
                                horizontal:
                                    AppTheme.spaceMD *
                                    AppTheme.spaceScale(context),
                              ),
                            ),
                            child: _isLoading
                                ? SizedBox(
                                    height:
                                        AppTheme.spaceXS *
                                        5 *
                                        AppTheme.spaceScale(context),
                                    width:
                                        AppTheme.spaceXS *
                                        5 *
                                        AppTheme.spaceScale(context),
                                    child: CircularProgressIndicator(
                                      strokeWidth: 2,
                                    ),
                                  )
                                : Text('Sign In', style: textTheme.bodyMedium),
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
          ),
          Positioned(
            bottom: AppTheme.spaceLG * AppTheme.spaceScale(context),
            right: AppTheme.spaceLG * AppTheme.spaceScale(context),
            width: AppTheme.iconXL * AppTheme.iconScale(context),
            child: Material(
              elevation: 4,
              shape: const CircleBorder(),
              color: colors.surfaceContainer,
              clipBehavior: Clip.antiAlias,
              child: IconButton(
                onPressed: () {
                  showDialog(
                    context: context,
                    builder: (ctx) => const AccountManagerDialog(),
                  );
                },
                icon: Icon(
                  Icons.swap_horiz,
                  size: AppTheme.iconMD * AppTheme.iconScale(context),
                  color: colors.primary,
                ),
                tooltip: "Switch Account",
              ),
            ),
          ),
        ],
      ),
    );
  }
}
