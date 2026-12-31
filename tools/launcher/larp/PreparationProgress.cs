using System;
using System.Text.RegularExpressions;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Automation;

// Progress is derived from the runtime's output, never from elapsed time.
internal sealed class PreparationProgress {
    internal string Phase {get; private set;}="Ready";
    internal long Done {get; private set;}
    internal long Total {get; private set;}
    internal string Unit {get; private set;}="pipelines";
    internal bool Active {get; private set;}
    internal bool Failed {get; private set;}
    internal void Begin(bool shaders) {Active=true;Failed=false;Done=Total=0;Unit=shaders?"shaders":"pipelines";Phase=shaders?"Building shaders":"Preparing pipelines";}
    internal void Observe(string line) {
        if(!Active)return;
        var count=Regex.Match(line,@"(Preparing pipelines|Building shaders|Scanning shader files):\s*(\d+)\s*/\s*(\d+)");
        if(count.Success&&long.TryParse(count.Groups[2].Value,out var done)&&long.TryParse(count.Groups[3].Value,out var total)&&total>0&&done<=total) {
            string phase=count.Groups[1].Value;
            if(Phase==phase&&Total==total&&done<Done)return;
            Phase=phase;Unit=phase=="Preparing pipelines"?"pipelines":phase=="Building shaders"?"shaders":"files";Done=done;Total=total;return;
        }
        if(line.StartsWith("Downloading ",StringComparison.Ordinal)) {Phase="Downloading required components";Done=Total=0;}
        else if(line.Contains("shader preparation finished")||line.Contains("shader folder preparation finished"))Phase="Finishing shader preparation";
        else if(line.Contains("pipelines: preload done, leaving"))Phase="Saving prepared graphics";
    }
    internal void Finish(bool success) {Active=false;Failed=!success;Phase=success?"Graphics preparation complete":"Graphics preparation did not complete";if(success&&Total>0)Done=Total;}
    internal static void SelfTest() {
        var p=new PreparationProgress();p.Begin(false);
        if(!p.Active||p.Total!=0)throw new Exception("Preparation must begin without a fabricated percentage.");
        p.Observe("Preparing pipelines: 386 / 5231");if(p.Done!=386||p.Total!=5231)throw new Exception("Pipeline counts were not displayed.");
        p.Observe("Preparing pipelines: 5232 / 5231");if(p.Done!=386)throw new Exception("Invalid counts changed progress.");
        p.Observe("Preparing pipelines: 400 / 5300");if(p.Total!=5300)throw new Exception("Growing queues must update the total.");
        p.Observe("Preparing pipelines: 399 / 5300");if(p.Done!=400)throw new Exception("Reordered worker output moved progress backwards.");
        p.Finish(false);if(!p.Failed||p.Done==p.Total)throw new Exception("Failure must not display completion.");
        p.Begin(true);if(p.Total!=0||p.Failed)throw new Exception("New shader work retained old counts.");
        p.Observe("Building shaders: 128 / 1024");if(p.Done!=128||p.Unit!="shaders")throw new Exception("Shader counts were not displayed.");
        p.Observe("Scanning shader files: 5 / 8");if(p.Done!=5||p.Unit!="files")throw new Exception("File scanning counts were not displayed.");
        p.Observe("Night Drive: shader folder preparation finished");p.Finish(true);if(p.Active||p.Failed)throw new Exception("Shader completion was not shown.");
        p.Observe("Building shaders: 0 / 10");if(p.Total!=8)throw new Exception("Late output changed completed preparation.");
        PreparationProgressView.SelfTest();
    }
}

internal sealed class PreparationProgressView {
    internal readonly Border View;
    readonly TextBlock phase=new TextBlock {Foreground=Brushes.WhiteSmoke,FontWeight=FontWeights.SemiBold,FontSize=15};
    readonly TextBlock detail=new TextBlock {Foreground=Brushes.LightGray,Margin=new Thickness(0,6,0,0),TextWrapping=TextWrapping.Wrap};
    readonly ProgressBar bar=new ProgressBar {Height=8,Minimum=0,Maximum=1,Margin=new Thickness(0,12,0,0),Foreground=new SolidColorBrush(Color.FromRgb(63,203,184)),Background=new SolidColorBrush(Color.FromRgb(11,26,33))};
    internal PreparationProgressView() {
        var body=new StackPanel();body.Children.Add(phase);body.Children.Add(bar);body.Children.Add(detail);
        View=new Border {Child=body,Padding=new Thickness(18),Margin=new Thickness(0,0,0,14),CornerRadius=new CornerRadius(12),Background=new SolidColorBrush(Color.FromRgb(18,39,48)),Visibility=Visibility.Collapsed};
        AutomationProperties.SetName(bar,"Graphics preparation progress");
    }
    internal void Update(PreparationProgress state) {
        View.Visibility=Visibility.Visible;phase.Text=state.Phase;bar.IsIndeterminate=state.Active&&state.Total==0;
        bar.Maximum=Math.Max(1,state.Total);bar.Value=!state.Active&&!state.Failed?bar.Maximum:state.Done;
        bar.Foreground=new SolidColorBrush(state.Failed?Color.FromRgb(232,138,134):Color.FromRgb(63,203,184));
        detail.Text=state.Failed?"See Activity for details. You can retry when ready.":!state.Active?"Ready to play.":state.Total>0?$"{state.Done:N0} of {state.Total:N0} {state.Unit} · {(100.0*state.Done/state.Total):0}%":"Working… Progress will appear when counts are available.";
        AutomationProperties.SetItemStatus(bar,detail.Text);
    }
    internal static void SelfTest() {
        var p=new PreparationProgress();var v=new PreparationProgressView();p.Begin(true);v.Update(p);
        if(!v.bar.IsIndeterminate||v.View.Visibility!=Visibility.Visible)throw new Exception("Unknown progress must show activity.");
        p.Observe("Building shaders: 128 / 1024");v.Update(p);
        if(v.bar.IsIndeterminate||v.bar.Value!=128||v.bar.Maximum!=1024||!v.detail.Text.Contains("shaders"))throw new Exception("Counted progress view is incorrect.");
        v.View.Measure(new Size(340,double.PositiveInfinity));v.View.Arrange(new Rect(0,0,340,v.View.DesiredSize.Height));
        if(v.View.DesiredSize.Height<=0)throw new Exception("Preparation card does not fit its layout.");
        p.Finish(false);v.Update(p);if(v.bar.IsIndeterminate||!v.detail.Text.Contains("retry"))throw new Exception("Failed preparation view is incorrect.");
        p.Begin(false);p.Finish(true);v.Update(p);if(v.bar.IsIndeterminate||v.detail.Text!="Ready to play.")throw new Exception("Completion view is incorrect.");
    }
}
