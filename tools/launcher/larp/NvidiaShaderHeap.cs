using System;
using System.Diagnostics;
using System.Globalization;
using System.Security.Principal;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Threading;

// larp keeps compiled pipeline code in an NVIDIA driver shader heap that is 512 MiB by
// default. Long sessions then end in a 0x887A0005 device removal, which is the crash
// that sends people looking for a fix in the first place. `larp nv-profile` changes the
// setting through the driver's own profile store.
//
// Reading is unprivileged and takes about 200 ms. Writing only works from an elevated
// process: the driver answers -137 (INVALID_USER_PRIVILEGE) otherwise, so the card
// raises the Microsoft UAC prompt itself instead of making people open a terminal.
internal sealed class NvidiaShaderHeap {
    // larp accepts only these two sizes (nvprofile::SIZES_MB); anything else is refused.
    internal static readonly int[] Sizes={1024,2048};
    internal const string Ours="Larp (shader heap)";
    const int CheckTimeoutMs=20000,ApplyTimeoutMs=90000;
    // 1223 from ShellExecute: the person dismissed the UAC prompt.
    const int Cancelled=-2,StartFailed=-1;

    internal bool? Nvidia;      // null: the adapter list could not be judged
    internal int? HeapMb;       // null: still the driver's 512 MiB default
    internal string Profile;    // the driver profile the executable matched, if any
    internal bool Checked;
    internal string Note;       // why a check could not run
    internal bool Running;      // an elevated apply is in flight
    internal string Message;    // the last action's result
    internal bool MessageGood;

    internal bool Applicable {get{return Checked&&Nvidia!=false;}}
    internal bool DefaultHeap {get{return HeapMb==null||HeapMb.Value<Sizes[0];}}
    internal bool CustomProfile {get{return Profile!=null&&Profile!=Ours;}}
    internal string CurrentText {
        get {return HeapMb==null?"Driver default (512 MiB)":HeapMb.Value.ToString("N0",CultureInfo.InvariantCulture)+" MiB";}
    }

    // Read-only and needs no elevation. The vendor probe is the launcher's existing one:
    // it returns true when every real adapter carries NVIDIA's PCI vendor id, false when
    // real adapters exist and none does, and null when it cannot tell. A mixed PC (NVIDIA
    // beside another vendor) is therefore still treated as having NVIDIA, which is what
    // the shader heap fix needs. The final word is the driver store itself, so a virtual
    // adapter or a machine with no NVIDIA driver ends up hidden rather than wrong.
    internal void Check(string runtime) {
        Checked=false;Note=null;Profile=null;HeapMb=null;
        if(LarpSetup.NvidiaOnly()==false) {Nvidia=false;Checked=true;return;}
        var result=Execute(runtime,"nv-profile",CheckTimeoutMs);
        if(result.TimedOut) {
            // Hide rather than claim a state we could not read.
            Note="The NVIDIA driver did not answer the check. Shader heap options stay hidden until it does.";
            return;
        }
        if(result.ExitCode!=0) {
            // No nvapi64.dll or no NVIDIA card in use: the error text says which.
            Nvidia=false;Checked=true;Note=FirstLine(result.Text);return;
        }
        Nvidia=LarpSetup.NvidiaOnly();
        bool matched=false;
        foreach(var line in result.Text.Split(new[]{'\r','\n'},StringSplitOptions.RemoveEmptyEntries))
            if(Parse(line))matched=true;
        // An answer we cannot read is not the same as the default; say so instead of
        // telling someone to apply a fix that may already be in place.
        if(!matched) {Note="The NVIDIA driver answered in a form Night Drive does not recognize, so the heap size is unknown here.";return;}
        if(HeapMb!=null&&HeapMb.Value>Sizes[Sizes.Length-1])HeapMb=null;
        Checked=true;
    }

    // "larp.exe: profile \"Larp (shader heap)\", shader heap 2048 MiB (0x80000000)"
    // "larp.exe: in no profile, shader heap not set (the driver's 512 MiB)"
    // Returns true when the line carried a heap state this file understands.
    bool Parse(string line) {
        int named=line.IndexOf("profile \"",StringComparison.Ordinal);
        if(named>=0) {
            int start=named+9,end=line.IndexOf('"',start);
            if(end>start)Profile=line.Substring(start,end-start);
        }
        int heap=line.IndexOf("shader heap ",StringComparison.Ordinal);
        if(heap<0)return false;
        string rest=line.Substring(heap+12).Trim();
        // "not set" comes first: its explanation also contains a MiB figure.
        if(rest.StartsWith("not set",StringComparison.OrdinalIgnoreCase)) {HeapMb=null;return true;}
        int mib=rest.IndexOf(" MiB",StringComparison.OrdinalIgnoreCase);
        if(mib<=0)return false;
        string number=rest.Substring(0,mib);
        int space=number.LastIndexOf(' ');
        if(space>=0)number=number.Substring(space+1);
        int value;
        if(!int.TryParse(number,NumberStyles.Integer,CultureInfo.InvariantCulture,out value))return false;
        HeapMb=value;
        return true;
    }

    static string FirstLine(string text) {
        foreach(var line in text.Split(new[]{'\r','\n'},StringSplitOptions.RemoveEmptyEntries))return line.Trim();
        return "The NVIDIA driver check did not report a state.";
    }

    static bool Elevated() {
        try {
            using(var identity=WindowsIdentity.GetCurrent())
                return new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator);
        } catch(Exception) {return false;}
    }

    struct Outcome {internal int ExitCode;internal string Text;internal bool TimedOut;}

    // Async reads with a hard deadline: a wedged driver must not freeze the launcher.
    static Outcome Execute(string runtime,string arguments,int timeoutMs) {
        var info=new ProcessStartInfo(runtime,arguments) {
            WorkingDirectory=System.IO.Path.GetDirectoryName(runtime),
            UseShellExecute=false,RedirectStandardOutput=true,RedirectStandardError=true,CreateNoWindow=true
        };
        var text=new System.Text.StringBuilder();
        object gate=new object();
        try {
            using(var child=new Process {StartInfo=info}) {
                DataReceivedEventHandler collect=(s,e)=>{if(e.Data!=null)lock(gate)text.AppendLine(e.Data);};
                child.OutputDataReceived+=collect;child.ErrorDataReceived+=collect;
                child.Start();child.BeginOutputReadLine();child.BeginErrorReadLine();
                if(!child.WaitForExit(timeoutMs)) {
                    try {child.Kill();} catch(InvalidOperationException) {}
                    child.WaitForExit(5000);
                    return new Outcome {ExitCode=StartFailed,Text="",TimedOut=true};
                }
                child.WaitForExit();
                lock(gate)return new Outcome {ExitCode=child.ExitCode,Text=text.ToString()};
            }
        } catch(System.ComponentModel.Win32Exception e) {
            return new Outcome {ExitCode=StartFailed,Text=e.Message};
        }
    }

    // The runtime rewrites its own argv path in the driver store, so the call has to go
    // through the same executable the launcher is about to run.
    static void Elevate(string runtime,string arguments,Dispatcher dispatcher,Action<Outcome> done) {
        var info=new ProcessStartInfo(runtime,arguments) {
            WorkingDirectory=System.IO.Path.GetDirectoryName(runtime),
            UseShellExecute=true,Verb="runas"
        };
        var child=new Process {StartInfo=info,EnableRaisingEvents=true};
        Action<Outcome> finish=outcome=>dispatcher.BeginInvoke((Action)(()=>{try{child.Dispose();}catch(InvalidOperationException){}done(outcome);}));
        child.Exited+=(s,e)=>{
            int code;
            try {code=child.ExitCode;} catch(InvalidOperationException) {code=StartFailed;}
            finish(new Outcome {ExitCode=code,Text=""});
        };
        try {child.Start();}
        catch(System.ComponentModel.Win32Exception e) {
            finish(new Outcome {ExitCode=e.NativeErrorCode==1223?Cancelled:StartFailed,Text=e.Message});
        }
    }

    // Presentation state lives in fields rather than captured locals: the elevated call
    // finishes on another thread and comes back through the dispatcher, so plain methods
    // keep the control flow readable and testable.
    Window host;
    Action<string> log;
    Border card;
    TextBlock current, explain, warning, feedback, note;
    Button fix, again;
    string runtimePath;

    internal FrameworkElement View(Window owner,string runtime,Action<string> activity) {
        host=owner;log=activity;runtimePath=runtime;
        current=new TextBlock {Style=(Style)owner.Resources["Hint"]};
        explain=new TextBlock {Style=(Style)owner.Resources["Hint"],Visibility=Visibility.Collapsed};
        note=new TextBlock {Style=(Style)owner.Resources["Hint"],Visibility=Visibility.Collapsed};
        warning=new TextBlock {Style=(Style)owner.Resources["Hint"],Visibility=Visibility.Collapsed};
        feedback=new TextBlock {Style=(Style)owner.Resources["Hint"],Visibility=Visibility.Collapsed};
        fix=new Button {Content="Use a larger shader heap",Margin=new Thickness(0,4,6,4),Padding=new Thickness(10,4,10,4)};
        fix.Click+=OnFix;
        again=new Button {Content="Check again",Margin=new Thickness(0,4,6,4),Padding=new Thickness(10,4,10,4)};
        again.Click+=OnAgain;
        var buttons=new WrapPanel {Margin=new Thickness(0,4,0,0)};
        buttons.Children.Add(fix);buttons.Children.Add(again);
        var body=new StackPanel();
        body.Children.Add(new TextBlock {Text="NVIDIA shader heap",Style=(Style)owner.Resources["Section"]});
        body.Children.Add(current);
        body.Children.Add(explain);
        body.Children.Add(warning);
        body.Children.Add(buttons);
        body.Children.Add(feedback);
        body.Children.Add(note);
        card=new Border {Style=(Style)owner.Resources["Card"],Child=body,Margin=new Thickness(0,0,0,12),Visibility=Visibility.Collapsed};
        try {Check(runtime);} catch(Exception e) {Note="The NVIDIA driver check failed: "+e.Message;}
        Render();
        return card;
    }

    void Say(string text,bool good) {
        Message=text;MessageGood=good;
        if(text!=null&&log!=null)log("NVIDIA shader heap: "+text);
        Render();
    }

    void OnAgain(object sender,RoutedEventArgs e) {
        if(Running)return;
        try {Check(runtimePath);} catch(Exception ex) {Say(ex.Message,false);return;}
        Render();
    }

    void OnFix(object sender,RoutedEventArgs e) {
        if(Running||!Applicable)return;
        int mb=Sizes[Sizes.Length-1];
        Running=true;Message=null;Render();
        Elevate(runtimePath,"nv-profile --mb "+mb.ToString(CultureInfo.InvariantCulture),host.Dispatcher,AfterApply);
    }

    // An elevated process cannot share our console, so the fresh read is the proof.
    void AfterApply(Outcome result) {
        Running=false;
        if(result.ExitCode==Cancelled) {Say("The Windows prompt was dismissed, so nothing changed.",false);return;}
        if(result.ExitCode!=0) {Say("Windows did not apply the change. Try again, or set it from an administrator prompt.",false);return;}
        try {Check(runtimePath);} catch(Exception ex) {Say("The change ran, but reading it back failed: "+ex.Message,false);return;}
        if(!Checked) {Say("The change ran, but the new value could not be read back.",false);return;}
        if(DefaultHeap) {Say("The change ran, but the driver still reports the default. Close and reopen the launcher to read it again.",false);return;}
        Say("Now "+CurrentText+". Start the title again to use it.",true);
    }

    void Render() {
        if(card==null)return;
        card.Visibility=Applicable?Visibility.Visible:Visibility.Collapsed;
        if(!Applicable)return;
        bool bad=DefaultHeap;
        current.Text=bad
            ?"Shader heap: "+CurrentText+" — long sessions can end with a “device removed” crash."
            :"Shader heap: "+CurrentText+" — Night Drive can use the larger heap.";
        current.Foreground=(Brush)host.Resources[bad?"Accent":"Sea"];
        explain.Visibility=bad?Visibility.Visible:Visibility.Collapsed;
        explain.Text="Compiled graphics live in a heap the NVIDIA driver caps at 512 MiB by default. Night Drive’s own log named this as the likely cause of a device-removed crash after about 18 minutes of play. Raising it to 2,048 MiB is the fix larp recommends; it applies to every copy of the runtime, so it survives launcher updates.";
        fix.Visibility=bad?Visibility.Visible:Visibility.Collapsed;
        fix.IsEnabled=!Running;
        fix.Content=Elevated()?"Set to 2,048 MiB":"Use a larger shader heap";
        again.IsEnabled=!Running;
        again.Content=Running?"Applying…":"Check again";
        warning.Visibility=CustomProfile?Visibility.Visible:Visibility.Collapsed;
        warning.Text="The runtime already sits in your NVIDIA profile “"+(Profile??"")+"”, so the size was recorded there. That profile cannot be undone from this launcher.";
        feedback.Visibility=Message==null?Visibility.Collapsed:Visibility.Visible;
        feedback.Text=Message??"";
        feedback.Foreground=(Brush)host.Resources[MessageGood?"Sea":"Accent"];
        note.Visibility=Note==null?Visibility.Collapsed:Visibility.Visible;
        note.Text=Note??"";
    }

    // A hint shown beside the card when the check itself could not run, so a hidden card
    // is never mistaken for "this PC has no NVIDIA card".
    internal static void Test() {
        var probe=new NvidiaShaderHeap();
        probe.Parse("larp.exe: profile \"Larp (shader heap)\", shader heap 2048 MiB (0x80000000)");
        if(probe.Profile!=Ours||probe.HeapMb!=2048||probe.DefaultHeap)throw new Exception("Shader heap reading of a set value failed");
        probe=new NvidiaShaderHeap();
        probe.Parse("larp.exe: in no profile, shader heap not set (the driver's 512 MiB)");
        if(probe.Profile!=null||probe.HeapMb!=null||!probe.DefaultHeap)throw new Exception("Shader heap reading of the default failed");
        probe=new NvidiaShaderHeap();
        probe.Parse("larp.exe: profile \"NVIDIA app\", shader heap 1024 MiB (0x40000000)");
        if(!probe.CustomProfile||probe.DefaultHeap)throw new Exception("Shader heap reading of an existing profile failed");
        probe=new NvidiaShaderHeap();
        if(probe.Parse("some other driver message"))throw new Exception("Unrecognised driver output must not read as a heap state");
        // Windows lists a virtual adapter too; only a real NVIDIA adapter counts.
        probe=new NvidiaShaderHeap();probe.Nvidia=false;probe.Checked=true;
        if(probe.Applicable)throw new Exception("Shader heap controls must stay hidden without an NVIDIA card");
        probe.Nvidia=null;
        if(!probe.Applicable)throw new Exception("Shader heap controls must show on a mixed-vendor PC");
        if(Sizes.Length!=2||Sizes[0]!=1024||Sizes[1]!=2048)throw new Exception("Shader heap sizes disagree with larp");
    }
}
